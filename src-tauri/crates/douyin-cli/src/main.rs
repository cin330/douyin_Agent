//! 抖音记忆助手 Rust CLI（共用 `douyin-core`，便于验证、脚本自动化与跨语言对拍）。

use clap::{Parser, Subcommand};
use douyin_core::build::{build, BuildOptions};
use douyin_core::chunker::build_chunks;
use douyin_core::config::{load_config, Paths};
use douyin_core::db;
use douyin_core::embedder::{create_embedder, CandleEmbedder, Embedder, CANDLE_VERSION};
use douyin_core::index::VectorStore;
use douyin_core::loader::import_paths;
use douyin_core::masking::{Masker, StreamUnmasker};
use douyin_core::report;
use douyin_core::retriever::{resolve_contacts, search};
use douyin_core::stats::{compute as compute_stats, stats_card, StatsFilter};
use std::fs;
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::Instant;

#[derive(Parser)]
#[command(name = "douyin-agent-rs", version, about = "抖音记忆助手 Rust 内核命令行工具")]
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
    /// 生成离线 HTML 年度报告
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
            println!("已生成年度报告：{}", target.display());
        }
        Cmd::Embed {
            texts,
            input_file,
            batch_size,
            warmup,
            runs,
            bench,
            write_db,
        } => {
            let (ids, input_texts) = load_embed_inputs(texts, input_file.as_deref())?;
            if bench {
                let candle = CandleEmbedder::new(&cfg, &paths);
                let model_load_ms = candle.preload_ms()?;
                let effective_bs = batch_size.unwrap_or(cfg.embedding.batch_size).max(1);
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
                        "peak_rss_mb": peak_rss_mb(),
                    }))?
                );
            } else {
                let mut local_cfg = cfg.clone();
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
