//! 栖语 Rust CLI（共用 `douyin-core`，便于验证、脚本自动化与跨语言对拍）。

use chrono::{Local, NaiveDate, TimeZone};
use clap::{Parser, Subcommand};
use douyin_core::ai::reranker::{apply_rerank, should_rerank, ApiReranker, Reranker};
use douyin_core::ai::usage::summarize_usage;
use douyin_core::build::{build, BuildOptions};
use douyin_core::chunker::build_chunks;
use douyin_core::collector::{
    compare_chatlab_jsonl_parity, resolve_collector_backend, validate_chatlab_jsonl,
};
use douyin_core::config::{load_config, Paths};
use douyin_core::db;
use douyin_core::embedder::{
    create_embedder, evaluate_quantization_compatibility, quantize_fp32_safetensors_to_int8,
    resolve_candle_model_dir, CandleEmbedder, Embedder, CANDLE_VERSION,
};
use douyin_core::index::VectorStore;
use douyin_core::loader::import_paths;
use douyin_core::masking::{Masker, StreamUnmasker};
use douyin_core::mcp::{McpServer, McpWhitelistSpec};
use douyin_core::report;
use douyin_core::retriever::{
    detect_contacts_in_text, extract_time_intent, resolve_contacts, search, search_enhanced,
    SearchOptions,
};
use douyin_core::stats::{compute as compute_stats, stats_card, StatsFilter};
use douyin_core::updater;
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(name = "douyin-agent-rs", version, about = "栖语 Rust 内核命令行工具")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// 只读查看本地知识库概览（不修改数据库）
    Overview {
        #[arg(long)]
        json: bool,
    },
    /// 导入 ChatLab JSONL / JSON 文件或目录
    Import {
        targets: Vec<PathBuf>,
        #[arg(long)]
        no_copy: bool,
        #[arg(long)]
        json: bool,
    },
    /// 增量建库（切块、FTS5 索引、向量化与统计卡片）
    Build {
        #[arg(long)]
        rebuild: bool,
        #[arg(long)]
        no_videos: bool,
    },
    /// 混合检索（只检索，不调用大模型）
    Search {
        query: String,
        #[arg(short = 'c', long)]
        contact: Option<String>,
        #[arg(short = 'k', long, default_value_t = 8)]
        k: usize,
        #[arg(long)]
        json: bool,
        /// 可选：预热 1 次后连续执行 N 次同进程混合检索并输出延迟统计 JSON
        #[arg(long, default_value_t = 0)]
        bench_runs: usize,
    },
    /// 精确统计
    Stats {
        #[arg(long)]
        year: Option<i32>,
        #[arg(long)]
        json: bool,
    },
    /// 生成「拾光」离线 HTML 年度报告
    Report {
        #[arg(long)]
        year: Option<i32>,
    },
    /// 使用 Candle 对指定文本进行向量化（兼容位置参数与 docs/candle-bench-protocol.md 压测协议）
    Embed {
        texts: Vec<String>,
        /// JSONL 输入文件（每行 {"id": "...", "text": "..."}）；传 "-" 表示从 stdin 读取
        #[arg(long)]
        input_file: Option<String>,
        /// 覆盖 config.yaml 中的 embedding.batch_size
        #[arg(long)]
        batch_size: Option<usize>,
        /// 覆盖推理精度（fp32 或 int8；int8 权重缺失或异常时自动回退 fp32）
        #[arg(long)]
        precision: Option<String>,
        /// 预热轮数（压测模式推荐传 2）
        #[arg(long, default_value_t = 0)]
        warmup: usize,
        /// 正式计时轮数（压测模式推荐传 5）
        #[arg(long, default_value_t = 1)]
        runs: usize,
        /// 压测模式：输出分阶段统计与吞吐 JSON，不序列化 vectors 数组
        #[arg(long)]
        bench: bool,
        /// 可选：压测模式每轮额外测量批量写入 SQLite chunk_vectors 耗时
        #[arg(long)]
        write_db: Option<PathBuf>,
    },
    /// 离线切块与脱敏对拍辅助命令（不加载 Embedding 模型，用于 Python↔Rust 对拍与基准测试）
    ParityPrep {
        #[arg(long)]
        mask_file: Option<PathBuf>,
        #[arg(long)]
        bench_stats: bool,
    },
    /// 查看模型路由 Token 消耗与耗时统计（读取 SQLite llm_usage 表）
    Usage {
        #[arg(long)]
        since_days: Option<i64>,
        #[arg(long)]
        json: bool,
    },
    /// 批量评测检索质量与延迟（同进程热态执行，支持增强时间/联系人识别与可选 Reranker）
    EvalSearch {
        /// 评测题集 JSON 文件路径（数组元素含 id、q，可选 contact/contacts/since_ts/until_ts）
        #[arg(long)]
        input: PathBuf,
        #[arg(long, default_value_t = 20)]
        candidate_k: usize,
        #[arg(long, default_value_t = 8)]
        final_k: usize,
        /// 启用增强检索（自动联系人识别 + 时间意图解析 + 时间偏置 + 低分噪声裁剪）
        #[arg(long)]
        enhanced: bool,
        /// 若配置了 reranker，额外执行精排并输出精排后排序
        #[arg(long)]
        rerank: bool,
        /// 固定时间基准（YYYY-MM-DD），确保相对时间题目可复现
        #[arg(long)]
        ref_date: Option<String>,
    },
    /// 启动本地只读 MCP Server（stdio JSON-RPC 2.0，强制脱敏与联系人白名单隔离）
    Mcp {
        /// 允许访问的会话 ID 白名单（可重复指定，或逗号分隔）
        #[arg(long = "allow-conv-id")]
        allow_conv_ids: Vec<String>,
        /// 允许访问的联系人姓名（精确匹配本地会话名并加入白名单，可重复指定）
        #[arg(long = "allow-contact")]
        allow_contacts: Vec<String>,
        /// 允许访问的人物 ID（展开为 person_conversations 中的平台会话，可重复指定）
        #[arg(long = "allow-person-id")]
        allow_person_ids: Vec<String>,
    },
    /// 将本地 FP32 model.safetensors 量化为 model_int8.safetensors，并可选评测旧索引 Recall@8 兼容性
    QuantizeEmbed {
        /// 本地模型目录（默认自动定位当前配置的 Candle 模型目录）
        #[arg(long)]
        model_dir: Option<PathBuf>,
        /// 输出量化权重路径（默认写入 `<model_dir>/model_int8.safetensors`）
        #[arg(long)]
        output: Option<PathBuf>,
        /// 可选：提供 JSONL 样本文件，对比 FP32 与 INT8 的余弦相似度及旧索引 Recall@8
        #[arg(long)]
        eval_file: Option<String>,
        #[arg(long, default_value_t = 8)]
        top_k: usize,
    },
    /// 检查原生采集后端回退状态，或对拍 Sidecar 与原生采集导出的 ChatLab JSONL
    CollectorCheck {
        /// Sidecar 基准导出的 ChatLab JSONL 文件路径
        #[arg(long)]
        baseline: Option<PathBuf>,
        /// 原生采集候选导出的 ChatLab JSONL 文件路径
        #[arg(long)]
        candidate: Option<PathBuf>,
    },
    /// 检查 GitHub Releases 是否有新版本
    CheckUpdate {
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("错误：{}", e);
        std::process::exit(1);
    }
}

async fn run() -> douyin_core::error::Result<()> {
    let cli = Cli::parse();
    let paths = Paths::resolve();
    let cfg = load_config(&paths)?;

    match cli.cmd {
        Cmd::Overview { json } => {
            let ov = db::read_overview(&paths, cfg.privacy.include_groups)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&ov)?);
            } else {
                println!(
                    "消息：{} 条 | 会话：{} 个 | 向量：{} 块 | 年份：{:?}",
                    ov.messages, ov.conversations, ov.vectors, ov.years
                );
            }
        }
        Cmd::Import {
            targets,
            no_copy,
            json,
        } => {
            let (reports, owner) = import_paths(&targets, &paths, Some(&cfg), !no_copy)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "owner": owner,
                        "reports": reports,
                    }))?
                );
            } else {
                for r in &reports {
                    println!("{}", r.summary());
                }
            }
        }
        Cmd::Build { rebuild, no_videos } => {
            let progress = std::sync::Arc::new(|stage: &str, done: usize, total: usize| {
                eprintln!("[{}] {}/{}", stage, done, total);
            });
            let rep = build(
                &paths,
                Some(&cfg),
                BuildOptions {
                    rebuild,
                    classify_videos: !no_videos,
                    on_progress: Some(progress),
                    ..Default::default()
                },
            )
            .await?;
            println!("{}", rep.summary());
        }
        Cmd::Search {
            query,
            contact,
            k,
            json,
            bench_runs,
        } => {
            let conn = db::connect(&paths)?;
            let emb = create_embedder(&cfg, &paths);
            let conv_ids = match contact {
                Some(c) => Some(resolve_contacts(&conn, &[c])?),
                None => None,
            };
            if bench_runs > 0 {
                // 预热：完成模型加载与 SQLite 向量矩阵缓存加载
                let warm_t0 = Instant::now();
                let warm_hits = search(
                    &conn,
                    emb.as_ref(),
                    &query,
                    &cfg.retrieval,
                    conv_ids.as_deref(),
                    None,
                    None,
                    Some(k),
                    None,
                )?;
                let cold_ms = round2(warm_t0.elapsed().as_secs_f64() * 1000.0);
                let mut runs_ms = Vec::with_capacity(bench_runs);
                for _ in 0..bench_runs {
                    let t0 = Instant::now();
                    let _ = search(
                        &conn,
                        emb.as_ref(),
                        &query,
                        &cfg.retrieval,
                        conv_ids.as_deref(),
                        None,
                        None,
                        Some(k),
                        None,
                    )?;
                    runs_ms.push(round2(t0.elapsed().as_secs_f64() * 1000.0));
                }
                let vectors = VectorStore::new(&conn).count()?;
                let min_ms = runs_ms.iter().copied().fold(f64::INFINITY, f64::min);
                let max_ms = runs_ms.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let out = serde_json::json!({
                    "query": query,
                    "vectors": vectors,
                    "hits": warm_hits.len(),
                    "cold_first_ms": cold_ms,
                    "runs_ms": runs_ms,
                    "median_ms": median_f64(&runs_ms),
                    "min_ms": min_ms,
                    "max_ms": max_ms,
                    "peak_rss_mb": peak_rss_mb(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
                return Ok(());
            }
            let hits = search(
                &conn,
                emb.as_ref(),
                &query,
                &cfg.retrieval,
                conv_ids.as_deref(),
                None,
                None,
                Some(k),
                None,
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&hits)?);
            } else {
                for (i, h) in hits.iter().enumerate() {
                    println!("[{}] ({:.4}) {}\n{}\n", i + 1, h.score, h.contact, h.text);
                }
            }
        }
        Cmd::Stats { year, json } => {
            let conn = db::connect(&paths)?;
            let rep = compute_stats(
                &conn,
                &StatsFilter {
                    year,
                    include_groups: cfg.privacy.include_groups,
                    ..Default::default()
                },
            )?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!("{}", stats_card(&rep, 10));
            }
        }
        Cmd::Report { year } => {
            let conn = db::connect(&paths)?;
            let rep = compute_stats(
                &conn,
                &StatsFilter {
                    year,
                    include_groups: cfg.privacy.include_groups,
                    ..Default::default()
                },
            )?;
            let target = report::write_report(&rep, &paths, None)?;
            println!("已生成拾光：{}", target.display());
        }
        Cmd::Embed {
            texts,
            input_file,
            batch_size,
            precision,
            warmup,
            runs,
            bench,
            write_db,
        } => {
            let (ids, input_texts) = load_embed_inputs(texts, input_file.as_deref())?;
            let mut local_cfg = cfg.clone();
            if let Some(ref prec) = precision {
                local_cfg.embedding.precision = prec.clone();
            }
            if bench {
                let candle = CandleEmbedder::new(&local_cfg, &paths);
                let model_load_ms = candle.preload_ms()?;
                let prec_status = candle.precision_status();
                let effective_bs = batch_size.unwrap_or(local_cfg.embedding.batch_size).max(1);
                let formal_runs = runs.max(1);

                for _ in 0..warmup {
                    let _ = candle.embed_documents_profiled(&input_texts, Some(effective_bs))?;
                }

                let mut total_runs = Vec::with_capacity(formal_runs);
                let mut tok_runs = Vec::with_capacity(formal_runs);
                let mut pad_runs = Vec::with_capacity(formal_runs);
                let mut inf_runs = Vec::with_capacity(formal_runs);
                let mut norm_runs = Vec::with_capacity(formal_runs);
                let mut db_runs = Vec::with_capacity(formal_runs);
                let mut eff_tokens = 0usize;
                let mut pad_tokens = 0usize;
                let mut dim = 512usize;

                for _ in 0..formal_runs {
                    let (vecs, st) =
                        candle.embed_documents_profiled(&input_texts, Some(effective_bs))?;
                    let mut db_ms = 0.0f64;
                    if let Some(ref db_path) = write_db {
                        let t_db = Instant::now();
                        let conn = db::connect_path(db_path)?;
                        let store = VectorStore::new(&conn);
                        store.clear()?;
                        store.upsert(&ids, &vecs)?;
                        db_ms = t_db.elapsed().as_secs_f64() * 1000.0;
                    }
                    eff_tokens = st.effective_tokens;
                    pad_tokens = st.padded_tokens;
                    dim = st.dim;
                    total_runs.push(round2(st.total_ms + db_ms));
                    tok_runs.push(st.tokenize_ms);
                    pad_runs.push(st.padding_ms);
                    inf_runs.push(st.inference_ms);
                    norm_runs.push(st.normalize_ms);
                    db_runs.push(db_ms);
                }

                let med_ms = median_f64(&total_runs);
                let min_ms = total_runs.iter().copied().fold(f64::INFINITY, f64::min);
                let max_ms = total_runs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let med_s = (med_ms / 1000.0).max(1e-6);
                let padding_ratio = pad_tokens as f64 / eff_tokens.max(1) as f64;

                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "model_id": candle.model_id(),
                        "engine": "candle",
                        "candle_version": CANDLE_VERSION,
                        "dim": dim,
                        "chunks": input_texts.len(),
                        "batch_size": effective_bs,
                        "rayon_threads": candle.rayon_threads(),
                        "model_load_ms": round2(model_load_ms),
                        "warmup_runs": warmup,
                        "formal_runs": formal_runs,
                        "tokens": {
                            "effective": eff_tokens,
                            "padded": pad_tokens,
                            "padding_ratio": round4(padding_ratio),
                        },
                        "runs_ms": total_runs,
                        "summary_ms": {
                            "median": round2(med_ms),
                            "min": round2(min_ms),
                            "max": round2(max_ms),
                        },
                        "stage_median_ms": {
                            "tokenize": round2(median_f64(&tok_runs)),
                            "padding": round2(median_f64(&pad_runs)),
                            "inference": round2(median_f64(&inf_runs)),
                            "normalize": round2(median_f64(&norm_runs)),
                            "db_write": round2(median_f64(&db_runs)),
                        },
                        "throughput": {
                            "chunks_per_sec": round2(input_texts.len() as f64 / med_s),
                            "effective_tokens_per_sec": round2(eff_tokens as f64 / med_s),
                        },
                        "precision_status": prec_status,
                        "peak_rss_mb": peak_rss_mb(),
                    }))?
                );
            } else {
                if let Some(bs) = batch_size {
                    local_cfg.embedding.batch_size = bs.max(1);
                }
                let emb = create_embedder(&local_cfg, &paths);
                let t0 = Instant::now();
                let vecs = emb.embed_documents(&input_texts, None)?;
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "model_id": emb.model_id(),
                        "elapsed_ms": elapsed_ms,
                        "dim": vecs.first().map(|v| v.len()).unwrap_or(0),
                        "vectors": vecs,
                    }))?
                );
            }
        }
        Cmd::ParityPrep {
            mask_file,
            bench_stats,
        } => {
            let conn = db::connect(&paths)?;
            let t0 = Instant::now();
            let chunks = build_chunks(&conn, &cfg.chunk, cfg.privacy.include_groups)?;
            let chunk_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let mut stats_all_ms: Option<f64> = None;
            let mut stats_year_switch_avg_ms: Option<f64> = None;
            if bench_stats {
                // 先预热一次 jieba-rs 词典（桌面端常驻进程仅冷加载一次）
                let _ = compute_stats(
                    &conn,
                    &StatsFilter {
                        include_groups: cfg.privacy.include_groups,
                        ..Default::default()
                    },
                )?;
                let ts0 = Instant::now();
                let _ = compute_stats(
                    &conn,
                    &StatsFilter {
                        include_groups: cfg.privacy.include_groups,
                        ..Default::default()
                    },
                )?;
                stats_all_ms = Some(ts0.elapsed().as_secs_f64() * 1000.0);

                let mut year_total = 0.0f64;
                for yr in [2024, 2025, 2024, 2025, 2024] {
                    let ty = Instant::now();
                    let _ = compute_stats(
                        &conn,
                        &StatsFilter {
                            year: Some(yr),
                            include_groups: cfg.privacy.include_groups,
                            ..Default::default()
                        },
                    )?;
                    year_total += ty.elapsed().as_secs_f64() * 1000.0;
                }
                stats_year_switch_avg_ms = Some(year_total / 5.0);
            }
            let mut masked_outputs = Vec::new();
            if let Some(path) = mask_file {
                let raw = fs::read_to_string(&path)?;
                let samples: Vec<String> = serde_json::from_str(&raw)?;
                let mut masker = Masker::load(&conn)?;
                for text in &samples {
                    let masked = masker.mask(text);
                    masked_outputs.push((text.clone(), masked));
                }
                masker.save(&conn)?;
                let mut su = StreamUnmasker::new(Some(masker));
                for (text, masked) in &masked_outputs {
                    let mut restored = String::new();
                    let chars: Vec<char> = masked.chars().collect();
                    for part in chars.chunks(2) {
                        let s: String = part.iter().collect();
                        restored.push_str(&su.feed(&s));
                    }
                    restored.push_str(&su.flush());
                    if &restored != text {
                        return Err(douyin_core::error::CoreError::Task(format!(
                            "流式脱敏还原不一致：原文={}，还原={}",
                            text, restored
                        )));
                    }
                }
            }
            let masking_json: Vec<serde_json::Value> = masked_outputs
                .into_iter()
                .map(|(original, masked)| {
                    serde_json::json!({
                        "original": original,
                        "masked": masked,
                    })
                })
                .collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "chunks_count": chunks.len(),
                    "chunk_ms": chunk_ms,
                    "stats_all_ms": stats_all_ms,
                    "stats_year_switch_avg_ms": stats_year_switch_avg_ms,
                    "chunks": chunks,
                    "masking": masking_json,
                }))?
            );
        }
        Cmd::Usage { since_days, json } => {
            let Some(conn) = db::open_readonly(&paths)? else {
                println!("暂无统计数据（数据库尚未创建）。");
                return Ok(());
            };
            let since_ts = since_days.map(|d| Local::now().timestamp() - d.max(0) * 86400);
            let summary = summarize_usage(&conn, since_ts)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&summary)?);
            } else {
                println!(
                    "总调用 {} 次（成功 {}），总 Token {}（Fast 占比 {:.1}%），平均耗时 {} ms",
                    summary.total.calls,
                    summary.total.ok_calls,
                    summary.total.total_tokens,
                    summary.fast_token_share * 100.0,
                    summary.total.avg_latency_ms
                );
                for (tier, b) in &summary.by_tier {
                    println!(
                        "  [{}] {} 次 | {} tokens | 平均 {} ms",
                        tier, b.calls, b.total_tokens, b.avg_latency_ms
                    );
                }
            }
        }
        Cmd::EvalSearch {
            input,
            candidate_k,
            final_k,
            enhanced,
            rerank,
            ref_date,
        } => {
            let raw = fs::read_to_string(&input)?;
            let queries: Vec<serde_json::Value> = serde_json::from_str(&raw)?;
            let conn = db::connect(&paths)?;
            let emb = create_embedder(&cfg, &paths);
            let _ = emb.embed_query("预热向量模型");

            let rr = if rerank && cfg.reranker_ready() {
                Some(ApiReranker::new(cfg.reranker.clone()))
            } else {
                None
            };

            let ref_now = ref_date
                .as_deref()
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
                .and_then(|d| d.and_hms_opt(12, 0, 0))
                .and_then(|ndt| Local.from_local_datetime(&ndt).earliest())
                .unwrap_or_else(Local::now);

            let mut latencies = Vec::with_capacity(queries.len());
            let mut results = Vec::with_capacity(queries.len());

            for (idx, item) in queries.iter().enumerate() {
                let id = item
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("q{:03}", idx + 1));
                let q = item.get("q").and_then(|v| v.as_str()).unwrap_or("");
                let explicit_contact = item
                    .get("contact")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| vec![s.to_string()]);
                let explicit_contacts = item
                    .get("contacts")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .filter(|v| !v.is_empty())
                    .or(explicit_contact);
                let explicit_since = item.get("since_ts").and_then(|v| v.as_i64());
                let explicit_until = item.get("until_ts").and_then(|v| v.as_i64());

                let t0 = Instant::now();
                let mut auto_contacts: Vec<String> = Vec::new();
                let conv_ids = if let Some(ref list) = explicit_contacts {
                    let ids = resolve_contacts(&conn, list)?;
                    if ids.is_empty() { None } else { Some(ids) }
                } else if enhanced {
                    let detected =
                        detect_contacts_in_text(&conn, q, cfg.privacy.include_groups)?;
                    auto_contacts = detected.iter().map(|(_, n)| n.clone()).collect();
                    if detected.is_empty() {
                        None
                    } else {
                        Some(detected.into_iter().map(|(id, _)| id).collect())
                    }
                } else {
                    None
                };

                let mut hits = if enhanced {
                    let ti = extract_time_intent(q, ref_now);
                    let auto_time = explicit_since.is_none()
                        && explicit_until.is_none()
                        && (ti.since.is_some() || ti.until.is_some());
                    let eff_since = explicit_since.or(ti.since);
                    let eff_until = explicit_until.or(ti.until);
                    let mut h = search_enhanced(
                        &conn,
                        emb.as_ref(),
                        q,
                        &cfg.retrieval,
                        &SearchOptions {
                            conv_ids: conv_ids.as_deref(),
                            since: eff_since,
                            until: eff_until,
                            k: Some(candidate_k.max(final_k)),
                            context: None,
                            bias: ti.bias,
                            extra_queries: &[],
                        },
                    )?;
                    if h.is_empty() && auto_time {
                        h = search_enhanced(
                            &conn,
                            emb.as_ref(),
                            q,
                            &cfg.retrieval,
                            &SearchOptions {
                                conv_ids: conv_ids.as_deref(),
                                since: None,
                                until: None,
                                k: Some(candidate_k.max(final_k)),
                                context: None,
                                bias: ti.bias,
                                extra_queries: &[],
                            },
                        )?;
                    }
                    h
                } else {
                    search(
                        &conn,
                        emb.as_ref(),
                        q,
                        &cfg.retrieval,
                        conv_ids.as_deref(),
                        explicit_since,
                        explicit_until,
                        Some(candidate_k.max(final_k)),
                        None,
                    )?
                };

                hits.sort_by(|a, b| b.score.total_cmp(&a.score));
                let candidate_hits: Vec<serde_json::Value> = hits
                    .iter()
                    .take(candidate_k)
                    .map(|h| {
                        serde_json::json!({
                            "chunk_id": h.chunk_id,
                            "contact": h.contact,
                            "score": round4(h.score),
                            "start_ts": h.start_ts,
                            "text": h.text,
                        })
                    })
                    .collect();

                let mut reranked = false;
                let final_hits_vec = if let Some(ref r) = rr {
                    if should_rerank(q, hits.len()) {
                        let docs: Vec<String> = hits
                            .iter()
                            .take(candidate_k)
                            .map(|h| h.text.clone())
                            .collect();
                        match r.rerank(q, &docs, final_k).await {
                            Ok(ranked) if !ranked.is_empty() => {
                                reranked = true;
                                apply_rerank(
                                    hits.into_iter().take(candidate_k).collect(),
                                    &ranked,
                                    final_k,
                                )
                            }
                            _ => hits.into_iter().take(final_k).collect(),
                        }
                    } else {
                        hits.into_iter().take(final_k).collect()
                    }
                } else {
                    hits.into_iter().take(final_k).collect()
                };

                let elapsed_ms = round2(t0.elapsed().as_secs_f64() * 1000.0);
                latencies.push(elapsed_ms);

                let final_hits_json: Vec<serde_json::Value> = final_hits_vec
                    .iter()
                    .map(|h| {
                        serde_json::json!({
                            "chunk_id": h.chunk_id,
                            "contact": h.contact,
                            "score": round4(h.score),
                            "start_ts": h.start_ts,
                            "text": h.text,
                        })
                    })
                    .collect();

                results.push(serde_json::json!({
                    "id": id,
                    "q": q,
                    "latency_ms": elapsed_ms,
                    "auto_contacts": auto_contacts,
                    "reranked": reranked,
                    "candidates": candidate_hits,
                    "hits": final_hits_json,
                }));
            }

            let mut sorted_lat = latencies.clone();
            sorted_lat.sort_by(|a, b| a.total_cmp(b));
            let p50 = round2(median_f64(&sorted_lat));
            let p95 = if sorted_lat.is_empty() {
                0.0
            } else {
                let idx = ((sorted_lat.len() as f64) * 0.95).ceil() as usize;
                round2(sorted_lat[idx.saturating_sub(1).min(sorted_lat.len() - 1)])
            };
            let mean = if latencies.is_empty() {
                0.0
            } else {
                round2(latencies.iter().sum::<f64>() / latencies.len() as f64)
            };

            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "model_id": emb.model_id(),
                    "enhanced": enhanced,
                    "rerank_enabled": rr.is_some(),
                    "queries": queries.len(),
                    "latency_ms": {
                        "p50": p50,
                        "p95": p95,
                        "mean": mean,
                    },
                    "peak_rss_mb": peak_rss_mb(),
                    "results": results,
                }))?
            );
        }
        Cmd::Mcp {
            allow_conv_ids,
            allow_contacts,
            allow_person_ids,
        } => {
            let spec = McpWhitelistSpec {
                conv_ids: allow_conv_ids,
                contacts: allow_contacts,
                person_ids: allow_person_ids,
            };
            let server = McpServer::new(paths, cfg, spec);
            server.run_stdio()?;
        }
        Cmd::QuantizeEmbed {
            model_dir,
            output,
            eval_file,
            top_k,
        } => {
            let dir = model_dir.unwrap_or_else(|| resolve_candle_model_dir(&cfg.embedding, &paths));
            let report = quantize_fp32_safetensors_to_int8(&dir, output.as_deref())?;
            let compat = if let Some(eval_path) = eval_file.as_deref() {
                let (_, samples) = load_embed_inputs(Vec::new(), Some(eval_path))?;
                let fp32 = CandleEmbedder::from_dir(&cfg.embedding.local_model, &dir, cfg.embedding.batch_size)
                    .with_precision("fp32");
                let int8 = CandleEmbedder::from_dir(&cfg.embedding.local_model, &dir, cfg.embedding.batch_size)
                    .with_precision("int8");
                let fp32_vecs = fp32.embed_documents(&samples, None)?;
                let int8_vecs = int8.embed_documents(&samples, None)?;
                Some(serde_json::json!({
                    "precision_status": int8.precision_status(),
                    "compatibility": evaluate_quantization_compatibility(&fp32_vecs, &int8_vecs, top_k),
                }))
            } else {
                None
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "quantization": report,
                    "eval": compat,
                }))?
            );
        }
        Cmd::CollectorCheck {
            baseline,
            candidate,
        } => {
            let backend = resolve_collector_backend(&cfg.collector, &paths);
            let parity = match (baseline.as_deref(), candidate.as_deref()) {
                (Some(b), Some(c)) => Some(serde_json::to_value(compare_chatlab_jsonl_parity(b, c)?)?),
                (Some(b), None) => Some(serde_json::to_value(validate_chatlab_jsonl(b)?)?),
                (None, Some(c)) => Some(serde_json::to_value(validate_chatlab_jsonl(c)?)?),
                (None, None) => None,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "backend": backend,
                    "parity": parity,
                }))?
            );
        }
        Cmd::CheckUpdate { json } => {
            let res = updater::check_for_updates(None, None, None).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else if res.has_update {
                println!(
                    "发现新版本：v{}（当前 v{}）\n发布页：{}",
                    res.latest_version, res.current_version, res.release_url
                );
                if let Some(asset) = &res.installer_asset {
                    println!(
                        "安装包：{}（{:.1} MB）\n下载地址：{}",
                        asset.name,
                        asset.size as f64 / (1024.0 * 1024.0),
                        asset.download_url
                    );
                }
            } else {
                println!(
                    "当前已是最新版本：v{}（最新 v{}）\n发布页：{}",
                    res.current_version, res.latest_version, res.release_url
                );
            }
        }
    }
    Ok(())
}

fn load_embed_inputs(
    positional: Vec<String>,
    input_file: Option<&str>,
) -> douyin_core::error::Result<(Vec<String>, Vec<String>)> {
    let Some(path) = input_file else {
        let ids: Vec<String> = (0..positional.len())
            .map(|i| format!("arg_{:05}", i))
            .collect();
        return Ok((ids, positional));
    };

    let raw = if path == "-" {
        let mut s = String::new();
        io::stdin().read_to_string(&mut s)?;
        s
    } else {
        fs::read_to_string(path)?
    };

    let mut ids = Vec::new();
    let mut texts = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(trimmed)?;
        let id = val
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("row_{:05}", idx));
        let text = val
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        ids.push(id);
        texts.push(text);
    }
    Ok((ids, texts))
}

fn median_f64(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) * 0.5
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn peak_rss_mb() -> Option<f64> {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmHWM:") {
                let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
                return Some(round2(kb / 1024.0));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
