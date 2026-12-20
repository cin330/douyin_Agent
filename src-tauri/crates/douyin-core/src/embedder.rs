//! 本地与远程向量化引擎（纯 Rust Candle + `gemm` AVX2/SIMD + Rayon 多核并行）。
//!
//! - 本地推理加载 HuggingFace `BAAI/bge-small-zh-v1.5` 的 `model.safetensors`（通过 `candle-core`），
//!   实现融合 QKV、零拷贝 strided Attention、末层 CLS-only 裁剪、精确 token 长度分桶与 Rayon 批级并行，
//!   在保持与 Python `fastembed`（ONNX FP32）余弦相似度 > 0.99999 的前提下显著提升 CPU 吞吐；
//! - 远程推理支持任意 OpenAI 兼容 `/embeddings` 接口（结合脱敏模块使用）。

use crate::config::{AppConfig, EmbeddingConfig, Paths};
use crate::error::{CoreError, Result};
use candle_core::{DType, Device, Tensor};
use gemm::Parallelism;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokenizers::{Tokenizer, TruncationParams};

pub const CANDLE_VERSION: &str = "0.8.4";
pub const FP32_WEIGHTS_FILE: &str = "model.safetensors";
pub const INT8_WEIGHTS_FILE: &str = "model_int8.safetensors";

/// 本地 Candle 推理权重精度模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EmbedPrecision {
    Fp32,
    Int8,
}

impl EmbedPrecision {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "int8" | "q8" | "qint8" => Self::Int8,
            _ => Self::Fp32,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fp32 => "fp32",
            Self::Int8 => "int8",
        }
    }
}

/// 量化加载与回退状态（保留原精度回退路径，便于压测脚本与诊断面板记录）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EmbedPrecisionStatus {
    pub requested: String,
    pub active: String,
    pub fell_back_to_fp32: bool,
    pub fallback_reason: Option<String>,
    pub weight_file: String,
    pub weight_bytes: u64,
}

/// FP32 -> INT8 对称逐通道量化产出报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuantizationReport {
    pub src_path: String,
    pub dst_path: String,
    pub src_bytes: u64,
    pub dst_bytes: u64,
    pub compression_ratio: f64,
    pub quantized_tensors: usize,
    pub preserved_fp32_tensors: usize,
}

/// INT8 向量与旧 FP32 索引的兼容性评测报告（余弦相似度 + Recall@K）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexCompatibilityReport {
    pub samples: usize,
    pub top_k: usize,
    pub min_cosine: f64,
    pub mean_cosine: f64,
    pub recall_at_k: f64,
    pub old_index_compatible: bool,
}

pub type EmbedProgress<'a> = &'a mut dyn FnMut(usize, usize);

pub trait Embedder: Send + Sync {
    /// 写入 `meta.embedding_model` 的唯一标识。
    fn model_id(&self) -> &str;
    /// 是否将文本发送到本机之外（决定建库前是否脱敏）。
    fn is_remote(&self) -> bool;
    /// 批量文档向量化，返回与 `texts` 等长的 L2 归一化 f32 向量。
    fn embed_documents(
        &self,
        texts: &[String],
        on_progress: Option<EmbedProgress<'_>>,
    ) -> Result<Vec<Vec<f32>>>;
    /// 单条查询向量化。
    fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
    /// 当前是否已常驻内存权重（用于资源监控与空闲卸载）。
    fn is_loaded(&self) -> bool {
        false
    }
    /// 立即释放已驻留的模型权重内存（下次调用时按需重新加载）。
    fn unload(&self) -> bool {
        false
    }
    /// 若距上次使用已超过 `timeout` 则自动释放模型权重（`timeout == 0` 表示不自动释放）。
    fn unload_if_idle(&self, _timeout: Duration) -> bool {
        false
    }
}

/// 单次批量向量化的分阶段耗时与 Token 统计（用于 `docs/candle-bench-protocol.md` 压测协议）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmbedProfileRun {
    pub total_ms: f64,
    pub tokenize_ms: f64,
    pub padding_ms: f64,
    pub inference_ms: f64,
    pub normalize_ms: f64,
    pub effective_tokens: usize,
    pub padded_tokens: usize,
    pub dim: usize,
}

pub fn l2_normalize_vec(v: &mut [f32]) {
    let norm_sq: f32 = v.iter().map(|x| x * x).sum();
    let norm = norm_sq.sqrt();
    if norm > 0.0 {
        let inv = 1.0 / norm;
        for x in v.iter_mut() {
            *x *= inv;
        }
    }
}

/// 查找本地模型目录：优先自定义目录，其次安装包自带目录，最后 `data/models/candle/<repo>`。
pub fn resolve_candle_model_dir(cfg: &EmbeddingConfig, paths: &Paths) -> PathBuf {
    if let Some(custom) = cfg
        .model_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(custom);
    }
    let bundled = paths.bundled_models_dir();
    if let Ok(marker_text) = fs::read_to_string(bundled.join("bundled.json")) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&marker_text) {
            if val.get("model").and_then(|v| v.as_str()) == Some(cfg.local_model.as_str()) {
                let candidate = bundled.join("candle");
                if candidate.join("model.safetensors").exists() {
                    return candidate;
                }
                if bundled.join("model.safetensors").exists() {
                    return bundled;
                }
            }
        }
    }
    let safe_name = cfg.local_model.replace('/', "--");
    paths.models().join("candle").join(safe_name)
}

#[derive(Debug, Deserialize)]
struct BertJsonConfig {
    hidden_size: usize,
    num_hidden_layers: usize,
    num_attention_heads: usize,
    intermediate_size: usize,
    max_position_embeddings: usize,
    #[serde(default = "default_ln_eps")]
    layer_norm_eps: f64,
}

fn default_ln_eps() -> f64 {
    1e-12
}

struct LayerNormWeights {
    weight: Vec<f32>,
    bias: Vec<f32>,
    eps: f64,
}

struct LinearWeights {
    /// 行主序 `[out_dim, in_dim]`
    weight: Vec<f32>,
    bias: Vec<f32>,
    in_dim: usize,
    out_dim: usize,
}

struct QuantizedLinearWeights {
    /// 对称逐通道 INT8 权重 `[out_dim, in_dim]`（磁盘与内存体积约为 FP32 的 1/4）
    q_weight: Vec<i8>,
    /// 每行缩放系数 `[out_dim]`：`w[r, c] ≈ q_weight[r, c] as f32 * scales[r]`
    scales: Vec<f32>,
    bias: Vec<f32>,
    in_dim: usize,
    out_dim: usize,
}

enum LinearLayer {
    Fp32(LinearWeights),
    Int8(QuantizedLinearWeights),
}

enum WordEmbeddings {
    Fp32 {
        weight: Vec<f32>,
        vocab_size: usize,
    },
    Int8 {
        q_weight: Vec<i8>,
        scales: Vec<f32>,
        vocab_size: usize,
    },
}

struct FastBertLayer {
    /// 融合 Q/K/V 权重（中间层 `[3*H, H]`）
    qkv: LinearLayer,
    /// 仅末层使用的独立 Q 权重（CLS-only 裁剪）与融合 KV 权重
    q_only: Option<LinearLayer>,
    kv_only: Option<LinearLayer>,
    attn_out: LinearLayer,
    attn_ln: LayerNormWeights,
    inter_dense: LinearLayer,
    out_dense: LinearLayer,
    out_ln: LayerNormWeights,
}

/// 纯 Rust 高性能 BERT 推理核心（通过 `candle-core` 加载 safetensors 权重，底层使用 `gemm` SIMD 微内核）。
struct FastCandleBert {
    hidden_size: usize,
    num_heads: usize,
    head_dim: usize,
    intermediate_size: usize,
    max_pos: usize,
    word_embeddings: WordEmbeddings,
    /// 预先与 `token_type_embeddings[0]` 相加的位置编码 `[max_pos, hidden_size]`
    pos_plus_type0: Vec<f32>,
    emb_ln: LayerNormWeights,
    layers: Vec<FastBertLayer>,
}

/// 每个工作线程复用的缓冲区，消除层间堆分配开销。
#[derive(Default)]
struct BertScratch {
    hidden: Vec<f32>,
    qkv: Vec<f32>,
    ctx: Vec<f32>,
    proj: Vec<f32>,
    inter: Vec<f32>,
    scores: Vec<f32>,
    q0: Vec<f32>,
    kv: Vec<f32>,
    cls_in: Vec<f32>,
    cls_ctx: Vec<f32>,
    cls_proj: Vec<f32>,
    cls_inter: Vec<f32>,
    dequant_w: Vec<f32>,
}

#[inline]
fn tensor_to_f32_vec(tensors: &HashMap<String, Tensor>, key: &str) -> Result<Vec<f32>> {
    let t = tensors
        .get(key)
        .or_else(|| tensors.get(&format!("bert.{}", key)))
        .ok_or_else(|| CoreError::Embedding(format!("模型权重缺少张量：{}", key)))?;
    let t = if t.dtype() == DType::F32 {
        t.contiguous()
    } else {
        t.to_dtype(DType::F32).and_then(|x| x.contiguous())
    }
    .map_err(|e| CoreError::Embedding(format!("转换张量 {} 失败：{}", key, e)))?;
    t.flatten_all()
        .and_then(|f| f.to_vec1::<f32>())
        .map_err(|e| CoreError::Embedding(format!("读取张量 {} 失败：{}", key, e)))
}

fn load_ln(tensors: &HashMap<String, Tensor>, prefix: &str, eps: f64) -> Result<LayerNormWeights> {
    let weight = tensor_to_f32_vec(tensors, &format!("{}.weight", prefix))
        .or_else(|_| tensor_to_f32_vec(tensors, &format!("{}.gamma", prefix)))?;
    let bias = tensor_to_f32_vec(tensors, &format!("{}.bias", prefix))
        .or_else(|_| tensor_to_f32_vec(tensors, &format!("{}.beta", prefix)))?;
    Ok(LayerNormWeights { weight, bias, eps })
}

fn load_linear(
    tensors: &HashMap<String, Tensor>,
    prefix: &str,
    in_dim: usize,
    out_dim: usize,
) -> Result<LinearWeights> {
    let weight = tensor_to_f32_vec(tensors, &format!("{}.weight", prefix))?;
    let bias = tensor_to_f32_vec(tensors, &format!("{}.bias", prefix))?;
    if weight.len() != out_dim * in_dim || bias.len() != out_dim {
        return Err(CoreError::Embedding(format!(
            "线性层 {} 维度不匹配：期望 [{}x{}]+{}，实际 {}+{}",
            prefix,
            out_dim,
            in_dim,
            out_dim,
            weight.len(),
            bias.len()
        )));
    }
    Ok(LinearWeights {
        weight,
        bias,
        in_dim,
        out_dim,
    })
}

#[inline]
fn tensor_to_i8_vec(tensors: &HashMap<String, Tensor>, key: &str) -> Result<Vec<i8>> {
    let t = tensors
        .get(key)
        .or_else(|| tensors.get(&format!("bert.{}", key)))
        .ok_or_else(|| CoreError::Embedding(format!("INT8 权重缺少张量：{}", key)))?;
    if t.dtype() != DType::U8 {
        return Err(CoreError::Embedding(format!(
            "INT8 权重张量 {} 类型应为 U8，实际 {:?}",
            key,
            t.dtype()
        )));
    }
    let raw = t
        .contiguous()
        .and_then(|x| x.flatten_all())
        .and_then(|f| f.to_vec1::<u8>())
        .map_err(|e| CoreError::Embedding(format!("读取 INT8 张量 {} 失败：{}", key, e)))?;
    Ok(raw.into_iter().map(|u| (u as i16 - 128) as i8).collect())
}

fn load_linear_int8(
    tensors: &HashMap<String, Tensor>,
    prefix: &str,
    in_dim: usize,
    out_dim: usize,
) -> Result<QuantizedLinearWeights> {
    let w_key = format!("{}.weight", prefix);
    let q_weight = tensor_to_i8_vec(tensors, &w_key)?;
    let scales = tensor_to_f32_vec(tensors, &format!("{}.scale", w_key))?;
    let bias = tensor_to_f32_vec(tensors, &format!("{}.bias", prefix))?;
    if q_weight.len() != out_dim * in_dim || scales.len() != out_dim || bias.len() != out_dim {
        return Err(CoreError::Embedding(format!(
            "INT8 线性层 {} 维度不匹配：期望 [{}x{}]+scale({}) + bias({})，实际 {}+{}+{}",
            prefix,
            out_dim,
            in_dim,
            out_dim,
            out_dim,
            q_weight.len(),
            scales.len(),
            bias.len()
        )));
    }
    Ok(QuantizedLinearWeights {
        q_weight,
        scales,
        bias,
        in_dim,
        out_dim,
    })
}

/// 矩阵乘加偏置（自动分派 FP32 / INT8 权重层；INT8 复用工作线程暂存区逐层反量化后走 SIMD GEMM）。
#[inline]
fn linear_forward_layer(
    x: &[f32],
    m: usize,
    layer: &LinearLayer,
    out: &mut [f32],
    par: Parallelism,
    dequant_buf: &mut Vec<f32>,
) {
    match layer {
        LinearLayer::Fp32(w) => linear_forward(x, m, w, out, par),
        LinearLayer::Int8(qw) => {
            let n = qw.out_dim;
            let k = qw.in_dim;
            dequant_buf.resize(n * k, 0.0);
            for (r, &scale) in qw.scales.iter().enumerate() {
                let src = &qw.q_weight[r * k..(r + 1) * k];
                let dst = &mut dequant_buf[r * k..(r + 1) * k];
                for (o, &q) in dst.iter_mut().zip(src.iter()) {
                    *o = (q as f32) * scale;
                }
            }
            unsafe {
                gemm::gemm::<f32>(
                    m,
                    n,
                    k,
                    out.as_mut_ptr(),
                    1,
                    n as isize,
                    false,
                    x.as_ptr(),
                    1,
                    k as isize,
                    dequant_buf.as_ptr(),
                    k as isize,
                    1,
                    0.0,
                    1.0,
                    false,
                    false,
                    false,
                    par,
                );
            }
            let bias = &qw.bias;
            for row in out.chunks_exact_mut(n) {
                for (o, &b) in row.iter_mut().zip(bias.iter()) {
                    *o += b;
                }
            }
        }
    }
}

/// 矩阵乘加偏置：`out[m, n] = x[m, k] * w[n, k]^T + bias[n]`（零拷贝转置）。
#[inline]
fn linear_forward(
    x: &[f32],
    m: usize,
    w: &LinearWeights,
    out: &mut [f32],
    par: Parallelism,
) {
    let n = w.out_dim;
    let k = w.in_dim;
    debug_assert_eq!(x.len(), m * k);
    debug_assert_eq!(out.len(), m * n);
    unsafe {
        gemm::gemm::<f32>(
            m,
            n,
            k,
            out.as_mut_ptr(),
            1,
            n as isize,
            false,
            x.as_ptr(),
            1,
            k as isize,
            w.weight.as_ptr(),
            k as isize,
            1,
            0.0,
            1.0,
            false,
            false,
            false,
            par,
        );
    }
    let bias = &w.bias;
    for row in out.chunks_exact_mut(n) {
        for (o, &b) in row.iter_mut().zip(bias.iter()) {
            *o += b;
        }
    }
}

/// 就地 LayerNorm（每行长度 `h`，用 f64 累加均值/方差避免精度漂移）。
#[inline]
fn layer_norm_inplace(data: &mut [f32], h: usize, ln: &LayerNormWeights) {
    let inv_h = 1.0f64 / (h as f64);
    let weight = &ln.weight;
    let bias = &ln.bias;
    let eps = ln.eps;
    for row in data.chunks_exact_mut(h) {
        let mut sum = 0.0f64;
        for &v in row.iter() {
            sum += v as f64;
        }
        let mean = sum * inv_h;
        let mut var = 0.0f64;
        for &v in row.iter() {
            let d = (v as f64) - mean;
            var += d * d;
        }
        let inv_std = (1.0 / (var * inv_h + eps).sqrt()) as f32;
        let mean_f = mean as f32;
        for ((v, &w), &b) in row.iter_mut().zip(weight.iter()).zip(bias.iter()) {
            *v = (*v - mean_f) * inv_std * w + b;
        }
    }
}

/// 高精度无分支近似 `erf(x)`（Abramowitz & Stegun 7.1.26，最大误差 1.5e-7，f32 精度完全足够且可自动 SIMD）。
#[inline(always)]
fn fast_erf(x: f32) -> f32 {
    let sign = x.signum();
    let ax = x.abs();
    let t = 1.0f32 / (1.0f32 + 0.3275911f32 * ax);
    let poly = ((((1.061405429f32 * t - 1.453152027f32) * t + 1.421413741f32) * t
        - 0.284496736f32)
        * t
        + 0.254829592f32)
        * t;
    sign * (1.0f32 - poly * (-ax * ax).exp())
}

#[inline]
fn gelu_erf_inplace(data: &mut [f32]) {
    const INV_SQRT_2: f32 = std::f32::consts::FRAC_1_SQRT_2;
    for x in data.iter_mut() {
        let v = *x;
        *x = 0.5f32 * v * (1.0f32 + fast_erf(v * INV_SQRT_2));
    }
}

#[inline]
fn softmax_row_inplace(row: &mut [f32]) {
    let mut max_v = f32::NEG_INFINITY;
    for &x in row.iter() {
        if x > max_v {
            max_v = x;
        }
    }
    let mut sum = 0.0f32;
    for x in row.iter_mut() {
        let e = (*x - max_v).exp();
        *x = e;
        sum += e;
    }
    let inv = 1.0f32 / sum;
    for x in row.iter_mut() {
        *x *= inv;
    }
}

impl FastCandleBert {
    fn load(weights_bytes: &[u8], cfg: &BertJsonConfig) -> Result<Self> {
        Self::load_with_precision(weights_bytes, cfg, EmbedPrecision::Fp32)
    }

    fn load_with_precision(
        weights_bytes: &[u8],
        cfg: &BertJsonConfig,
        precision: EmbedPrecision,
    ) -> Result<Self> {
        let tensors = candle_core::safetensors::load_buffer(weights_bytes, &Device::Cpu)
            .map_err(|e| CoreError::Embedding(format!("加载 safetensors 权重失败：{}", e)))?;

        let h = cfg.hidden_size;
        let inter = cfg.intermediate_size;
        let heads = cfg.num_attention_heads;
        if heads == 0 || !h.is_multiple_of(heads) {
            return Err(CoreError::Embedding("BERT 注意力头配置非法".to_string()));
        }
        let head_dim = h / heads;

        let word_embeddings = match precision {
            EmbedPrecision::Fp32 => {
                let w = tensor_to_f32_vec(&tensors, "embeddings.word_embeddings.weight")?;
                let vocab_size = w.len() / h;
                if vocab_size == 0 {
                    return Err(CoreError::Embedding("word_embeddings 维度不足".to_string()));
                }
                WordEmbeddings::Fp32 {
                    weight: w,
                    vocab_size,
                }
            }
            EmbedPrecision::Int8 => {
                let q = tensor_to_i8_vec(&tensors, "embeddings.word_embeddings.weight")?;
                let scales =
                    tensor_to_f32_vec(&tensors, "embeddings.word_embeddings.weight.scale")?;
                let vocab_size = scales.len();
                if vocab_size == 0 || q.len() != vocab_size * h {
                    return Err(CoreError::Embedding(
                        "INT8 word_embeddings 维度与 scale 不匹配".to_string(),
                    ));
                }
                WordEmbeddings::Int8 {
                    q_weight: q,
                    scales,
                    vocab_size,
                }
            }
        };
        let mut pos_emb = tensor_to_f32_vec(&tensors, "embeddings.position_embeddings.weight")?;
        let type_emb = tensor_to_f32_vec(&tensors, "embeddings.token_type_embeddings.weight")?;
        if type_emb.len() < h {
            return Err(CoreError::Embedding("token_type_embeddings 维度不足".to_string()));
        }
        // 预先将 token_type_embeddings[0] 融合进所有位置向量
        let type0 = &type_emb[..h];
        for pos_row in pos_emb.chunks_exact_mut(h) {
            for (p, &t) in pos_row.iter_mut().zip(type0.iter()) {
                *p += t;
            }
        }
        let emb_ln = load_ln(&tensors, "embeddings.LayerNorm", cfg.layer_norm_eps)?;

        let mut layers = Vec::with_capacity(cfg.num_hidden_layers);
        for i in 0..cfg.num_hidden_layers {
            let p = format!("encoder.layer.{}", i);
            let is_last = i + 1 == cfg.num_hidden_layers;

            let (qkv, q_only, kv_only, attn_out, inter_dense, out_dense) = match precision {
                EmbedPrecision::Fp32 => {
                    let q = load_linear(&tensors, &format!("{}.attention.self.query", p), h, h)?;
                    let k = load_linear(&tensors, &format!("{}.attention.self.key", p), h, h)?;
                    let v = load_linear(&tensors, &format!("{}.attention.self.value", p), h, h)?;

                    let mut qkv_w = Vec::with_capacity(3 * h * h);
                    qkv_w.extend_from_slice(&q.weight);
                    qkv_w.extend_from_slice(&k.weight);
                    qkv_w.extend_from_slice(&v.weight);
                    let mut qkv_b = Vec::with_capacity(3 * h);
                    qkv_b.extend_from_slice(&q.bias);
                    qkv_b.extend_from_slice(&k.bias);
                    qkv_b.extend_from_slice(&v.bias);

                    let (q_only, kv_only) = if is_last {
                        let mut kv_w = Vec::with_capacity(2 * h * h);
                        kv_w.extend_from_slice(&k.weight);
                        kv_w.extend_from_slice(&v.weight);
                        let mut kv_b = Vec::with_capacity(2 * h);
                        kv_b.extend_from_slice(&k.bias);
                        kv_b.extend_from_slice(&v.bias);
                        (
                            Some(LinearLayer::Fp32(q)),
                            Some(LinearLayer::Fp32(LinearWeights {
                                weight: kv_w,
                                bias: kv_b,
                                in_dim: h,
                                out_dim: 2 * h,
                            })),
                        )
                    } else {
                        (None, None)
                    };
                    (
                        LinearLayer::Fp32(LinearWeights {
                            weight: qkv_w,
                            bias: qkv_b,
                            in_dim: h,
                            out_dim: 3 * h,
                        }),
                        q_only,
                        kv_only,
                        LinearLayer::Fp32(load_linear(
                            &tensors,
                            &format!("{}.attention.output.dense", p),
                            h,
                            h,
                        )?),
                        LinearLayer::Fp32(load_linear(
                            &tensors,
                            &format!("{}.intermediate.dense", p),
                            h,
                            inter,
                        )?),
                        LinearLayer::Fp32(load_linear(
                            &tensors,
                            &format!("{}.output.dense", p),
                            inter,
                            h,
                        )?),
                    )
                }
                EmbedPrecision::Int8 => {
                    let q =
                        load_linear_int8(&tensors, &format!("{}.attention.self.query", p), h, h)?;
                    let k = load_linear_int8(&tensors, &format!("{}.attention.self.key", p), h, h)?;
                    let v =
                        load_linear_int8(&tensors, &format!("{}.attention.self.value", p), h, h)?;

                    let mut qkv_w = Vec::with_capacity(3 * h * h);
                    qkv_w.extend_from_slice(&q.q_weight);
                    qkv_w.extend_from_slice(&k.q_weight);
                    qkv_w.extend_from_slice(&v.q_weight);
                    let mut qkv_s = Vec::with_capacity(3 * h);
                    qkv_s.extend_from_slice(&q.scales);
                    qkv_s.extend_from_slice(&k.scales);
                    qkv_s.extend_from_slice(&v.scales);
                    let mut qkv_b = Vec::with_capacity(3 * h);
                    qkv_b.extend_from_slice(&q.bias);
                    qkv_b.extend_from_slice(&k.bias);
                    qkv_b.extend_from_slice(&v.bias);

                    let (q_only, kv_only) = if is_last {
                        let mut kv_w = Vec::with_capacity(2 * h * h);
                        kv_w.extend_from_slice(&k.q_weight);
                        kv_w.extend_from_slice(&v.q_weight);
                        let mut kv_s = Vec::with_capacity(2 * h);
                        kv_s.extend_from_slice(&k.scales);
                        kv_s.extend_from_slice(&v.scales);
                        let mut kv_b = Vec::with_capacity(2 * h);
                        kv_b.extend_from_slice(&k.bias);
                        kv_b.extend_from_slice(&v.bias);
                        (
                            Some(LinearLayer::Int8(q)),
                            Some(LinearLayer::Int8(QuantizedLinearWeights {
                                q_weight: kv_w,
                                scales: kv_s,
                                bias: kv_b,
                                in_dim: h,
                                out_dim: 2 * h,
                            })),
                        )
                    } else {
                        (None, None)
                    };
                    (
                        LinearLayer::Int8(QuantizedLinearWeights {
                            q_weight: qkv_w,
                            scales: qkv_s,
                            bias: qkv_b,
                            in_dim: h,
                            out_dim: 3 * h,
                        }),
                        q_only,
                        kv_only,
                        LinearLayer::Int8(load_linear_int8(
                            &tensors,
                            &format!("{}.attention.output.dense", p),
                            h,
                            h,
                        )?),
                        LinearLayer::Int8(load_linear_int8(
                            &tensors,
                            &format!("{}.intermediate.dense", p),
                            h,
                            inter,
                        )?),
                        LinearLayer::Int8(load_linear_int8(
                            &tensors,
                            &format!("{}.output.dense", p),
                            inter,
                            h,
                        )?),
                    )
                }
            };

            let attn_ln = load_ln(
                &tensors,
                &format!("{}.attention.output.LayerNorm", p),
                cfg.layer_norm_eps,
            )?;
            let out_ln =
                load_ln(&tensors, &format!("{}.output.LayerNorm", p), cfg.layer_norm_eps)?;

            layers.push(FastBertLayer {
                qkv,
                q_only,
                kv_only,
                attn_out,
                attn_ln,
                inter_dense,
                out_dense,
                out_ln,
            });
        }

        Ok(Self {
            hidden_size: h,
            num_heads: heads,
            head_dim,
            intermediate_size: inter,
            max_pos: cfg.max_position_embeddings,
            word_embeddings,
            pos_plus_type0: pos_emb,
            emb_ln,
            layers,
        })
    }

    /// 前向计算一个微批次，返回未归一化的 CLS 向量 `[batch_size, hidden_size]`。
    fn forward_cls_batch(
        &self,
        input_ids: &[u32],
        eff_lens: &[usize],
        seq_len: usize,
        par: Parallelism,
        scratch: &mut BertScratch,
    ) -> Vec<f32> {
        let b = eff_lens.len();
        let h = self.hidden_size;
        let inter = self.intermediate_size;
        let heads = self.num_heads;
        let d = self.head_dim;
        let total_toks = b * seq_len;
        let inv_sqrt_d = 1.0f32 / (d as f32).sqrt();

        scratch.hidden.resize(total_toks * h, 0.0);

        // 1. Embeddings（word + pos + type0 + LayerNorm）
        match &self.word_embeddings {
            WordEmbeddings::Fp32 { weight, vocab_size } => {
                for bi in 0..b {
                    let eff = eff_lens[bi].min(seq_len).min(self.max_pos);
                    let id_base = bi * seq_len;
                    for pos in 0..seq_len {
                        let dst =
                            &mut scratch.hidden[(id_base + pos) * h..(id_base + pos + 1) * h];
                        if pos < eff {
                            let tid = (input_ids[id_base + pos] as usize).min(vocab_size - 1);
                            let w = &weight[tid * h..(tid + 1) * h];
                            let p = &self.pos_plus_type0[pos * h..(pos + 1) * h];
                            for ((o, &wv), &pv) in dst.iter_mut().zip(w.iter()).zip(p.iter()) {
                                *o = wv + pv;
                            }
                        } else {
                            dst.fill(0.0);
                        }
                    }
                }
            }
            WordEmbeddings::Int8 {
                q_weight,
                scales,
                vocab_size,
            } => {
                for bi in 0..b {
                    let eff = eff_lens[bi].min(seq_len).min(self.max_pos);
                    let id_base = bi * seq_len;
                    for pos in 0..seq_len {
                        let dst =
                            &mut scratch.hidden[(id_base + pos) * h..(id_base + pos + 1) * h];
                        if pos < eff {
                            let tid = (input_ids[id_base + pos] as usize).min(vocab_size - 1);
                            let qw = &q_weight[tid * h..(tid + 1) * h];
                            let sc = scales[tid];
                            let p = &self.pos_plus_type0[pos * h..(pos + 1) * h];
                            for ((o, &qv), &pv) in dst.iter_mut().zip(qw.iter()).zip(p.iter()) {
                                *o = (qv as f32) * sc + pv;
                            }
                        } else {
                            dst.fill(0.0);
                        }
                    }
                }
            }
        }
        // 只对有效 token 做 Embedding LayerNorm
        for bi in 0..b {
            let eff = eff_lens[bi].min(seq_len);
            let start = bi * seq_len * h;
            layer_norm_inplace(&mut scratch.hidden[start..start + eff * h], h, &self.emb_ln);
        }

        let num_layers = self.layers.len();
        // 2. 前 N-1 层完整 Transformer
        if num_layers > 1 {
            scratch.qkv.resize(total_toks * 3 * h, 0.0);
            scratch.ctx.resize(total_toks * h, 0.0);
            scratch.proj.resize(total_toks * h, 0.0);
            scratch.inter.resize(total_toks * inter, 0.0);
            scratch.scores.resize(seq_len * seq_len, 0.0);
        }

        for layer in &self.layers[..num_layers.saturating_sub(1)] {
            // 融合 QKV 单次 2D GEMM
            linear_forward_layer(
                &scratch.hidden,
                total_toks,
                &layer.qkv,
                &mut scratch.qkv,
                par,
                &mut scratch.dequant_w,
            );

            // 零拷贝 strided Multi-Head Self-Attention（仅对每条样本的 0..eff_len 计算）
            for bi in 0..b {
                let len = eff_lens[bi].min(seq_len);
                if len == 0 {
                    continue;
                }
                let qkv_sample = &scratch.qkv[bi * seq_len * 3 * h..];
                let ctx_sample = &mut scratch.ctx[bi * seq_len * h..];
                let scores = &mut scratch.scores[..len * len];

                for head in 0..heads {
                    let q_ptr = unsafe { qkv_sample.as_ptr().add(head * d) };
                    let k_ptr = unsafe { qkv_sample.as_ptr().add(h + head * d) };
                    let v_ptr = unsafe { qkv_sample.as_ptr().add(2 * h + head * d) };
                    let out_ptr = unsafe { ctx_sample.as_mut_ptr().add(head * d) };

                    // scores[len, len] = Q[len, d] * K[len, d]^T * inv_sqrt_d
                    unsafe {
                        gemm::gemm::<f32>(
                            len,
                            len,
                            d,
                            scores.as_mut_ptr(),
                            1,
                            len as isize,
                            false,
                            q_ptr,
                            1,
                            (3 * h) as isize,
                            k_ptr,
                            (3 * h) as isize,
                            1,
                            0.0,
                            inv_sqrt_d,
                            false,
                            false,
                            false,
                            par,
                        );
                    }
                    for row in scores.chunks_exact_mut(len) {
                        softmax_row_inplace(row);
                    }
                    // ctx[len, d] = scores[len, len] * V[len, d]
                    unsafe {
                        gemm::gemm::<f32>(
                            len,
                            d,
                            len,
                            out_ptr,
                            1,
                            h as isize,
                            false,
                            scores.as_ptr(),
                            1,
                            len as isize,
                            v_ptr,
                            1,
                            (3 * h) as isize,
                            0.0,
                            1.0,
                            false,
                            false,
                            false,
                            par,
                        );
                    }
                }
            }

            // Attention output dense + residual + LayerNorm
            linear_forward_layer(
                &scratch.ctx,
                total_toks,
                &layer.attn_out,
                &mut scratch.proj,
                par,
                &mut scratch.dequant_w,
            );
            for (p, &x) in scratch.proj.iter_mut().zip(scratch.hidden.iter()) {
                *p += x;
            }
            for bi in 0..b {
                let eff = eff_lens[bi].min(seq_len);
                let start = bi * seq_len * h;
                layer_norm_inplace(&mut scratch.proj[start..start + eff * h], h, &layer.attn_ln);
            }

            // FFN intermediate + GELU + output + residual + LayerNorm
            linear_forward_layer(
                &scratch.proj,
                total_toks,
                &layer.inter_dense,
                &mut scratch.inter,
                par,
                &mut scratch.dequant_w,
            );
            gelu_erf_inplace(&mut scratch.inter);
            linear_forward_layer(
                &scratch.inter,
                total_toks,
                &layer.out_dense,
                &mut scratch.hidden,
                par,
                &mut scratch.dequant_w,
            );
            for (o, &r) in scratch.hidden.iter_mut().zip(scratch.proj.iter()) {
                *o += r;
            }
            for bi in 0..b {
                let eff = eff_lens[bi].min(seq_len);
                let start = bi * seq_len * h;
                layer_norm_inplace(&mut scratch.hidden[start..start + eff * h], h, &layer.out_ln);
            }
        }

        // 3. 末层 CLS-only 裁剪（数学上与全序列前向再取 token 0 完全等价）
        let last = self.layers.last().expect("BERT 至少包含 1 层");
        let q_w = last.q_only.as_ref().expect("末层具备独立 Q 权重");
        let kv_w = last.kv_only.as_ref().expect("末层具备融合 KV 权重");

        scratch.cls_in.resize(b * h, 0.0);
        for bi in 0..b {
            let src = &scratch.hidden[bi * seq_len * h..bi * seq_len * h + h];
            scratch.cls_in[bi * h..(bi + 1) * h].copy_from_slice(src);
        }

        scratch.q0.resize(b * h, 0.0);
        linear_forward_layer(&scratch.cls_in, b, q_w, &mut scratch.q0, par, &mut scratch.dequant_w);

        scratch.kv.resize(total_toks * 2 * h, 0.0);
        linear_forward_layer(
            &scratch.hidden,
            total_toks,
            kv_w,
            &mut scratch.kv,
            par,
            &mut scratch.dequant_w,
        );

        scratch.cls_ctx.resize(b * h, 0.0);
        scratch.scores.resize(seq_len, 0.0);

        for bi in 0..b {
            let len = eff_lens[bi].min(seq_len);
            if len == 0 {
                continue;
            }
            let q_sample = &scratch.q0[bi * h..(bi + 1) * h];
            let kv_sample = &scratch.kv[bi * seq_len * 2 * h..];
            let out_sample = &mut scratch.cls_ctx[bi * h..(bi + 1) * h];
            let scores = &mut scratch.scores[..len];

            for head in 0..heads {
                let qh = &q_sample[head * d..(head + 1) * d];
                // 计算 token 0 与所有有效位置的点积
                for j in 0..len {
                    let kh = &kv_sample[j * 2 * h + head * d..j * 2 * h + (head + 1) * d];
                    let mut dot = 0.0f32;
                    for (&a, &kv) in qh.iter().zip(kh.iter()) {
                        dot += a * kv;
                    }
                    scores[j] = dot * inv_sqrt_d;
                }
                softmax_row_inplace(scores);

                let dst_h = &mut out_sample[head * d..(head + 1) * d];
                dst_h.fill(0.0);
                for (j, &prob) in scores.iter().enumerate() {
                    let vh = &kv_sample[j * 2 * h + h + head * d..j * 2 * h + h + (head + 1) * d];
                    for (o, &vv) in dst_h.iter_mut().zip(vh.iter()) {
                        *o += prob * vv;
                    }
                }
            }
        }

        scratch.cls_proj.resize(b * h, 0.0);
        linear_forward_layer(
            &scratch.cls_ctx,
            b,
            &last.attn_out,
            &mut scratch.cls_proj,
            par,
            &mut scratch.dequant_w,
        );
        for (p, &r) in scratch.cls_proj.iter_mut().zip(scratch.cls_in.iter()) {
            *p += r;
        }
        layer_norm_inplace(&mut scratch.cls_proj, h, &last.attn_ln);

        scratch.cls_inter.resize(b * inter, 0.0);
        linear_forward_layer(
            &scratch.cls_proj,
            b,
            &last.inter_dense,
            &mut scratch.cls_inter,
            par,
            &mut scratch.dequant_w,
        );
        gelu_erf_inplace(&mut scratch.cls_inter);

        let mut cls_out = vec![0.0f32; b * h];
        linear_forward_layer(
            &scratch.cls_inter,
            b,
            &last.out_dense,
            &mut cls_out,
            par,
            &mut scratch.dequant_w,
        );
        for (o, &r) in cls_out.iter_mut().zip(scratch.cls_proj.iter()) {
            *o += r;
        }
        layer_norm_inplace(&mut cls_out, h, &last.out_ln);
        cls_out
    }
}

struct CandleEngine {
    model: FastCandleBert,
    tokenizer: Tokenizer,
    load_ms: f64,
    worker_pool: rayon::ThreadPool,
    worker_threads: usize,
    precision_status: EmbedPrecisionStatus,
}

impl CandleEngine {
    fn load_from_dir_with_precision(dir: &Path, requested: EmbedPrecision) -> Result<Self> {
        let t0 = Instant::now();
        let config_path = dir.join("config.json");
        let tokenizer_path = dir.join("tokenizer.json");
        let fp32_path = dir.join(FP32_WEIGHTS_FILE);
        let int8_path = dir.join(INT8_WEIGHTS_FILE);

        let config_str = fs::read_to_string(&config_path).map_err(|e| {
            CoreError::Embedding(format!(
                "无法读取模型配置 {}：{}",
                config_path.display(),
                e
            ))
        })?;
        let bert_cfg: BertJsonConfig = serde_json::from_str(&config_str)
            .map_err(|e| CoreError::Embedding(format!("模型 config.json 解析失败：{}", e)))?;

        let mut tokenizer = Tokenizer::from_file(&tokenizer_path).map_err(|e| {
            CoreError::Embedding(format!(
                "无法加载分词器 {}：{}",
                tokenizer_path.display(),
                e
            ))
        })?;
        let _ = tokenizer.with_truncation(Some(TruncationParams {
            max_length: bert_cfg.max_position_embeddings.min(512),
            ..Default::default()
        }));
        // 关闭分词器自动 padding，由长度分桶器按精确 token 长度打包以最大化减少无效计算
        tokenizer.with_padding(None);

        let (model, precision_status) = if requested == EmbedPrecision::Int8 {
            if int8_path.is_file() {
                match fs::read(&int8_path).map_err(CoreError::Io).and_then(|bytes| {
                    let len = bytes.len() as u64;
                    FastCandleBert::load_with_precision(&bytes, &bert_cfg, EmbedPrecision::Int8)
                        .map(|m| (m, len))
                }) {
                    Ok((m, len)) => (
                        m,
                        EmbedPrecisionStatus {
                            requested: "int8".to_string(),
                            active: "int8".to_string(),
                            fell_back_to_fp32: false,
                            fallback_reason: None,
                            weight_file: INT8_WEIGHTS_FILE.to_string(),
                            weight_bytes: len,
                        },
                    ),
                    Err(int8_err) => {
                        let weights_bytes = fs::read(&fp32_path).map_err(|e| {
                            CoreError::Embedding(format!(
                                "无法读取原精度模型权重 {}：{}",
                                fp32_path.display(),
                                e
                            ))
                        })?;
                        let len = weights_bytes.len() as u64;
                        let m = FastCandleBert::load(&weights_bytes, &bert_cfg)?;
                        (
                            m,
                            EmbedPrecisionStatus {
                                requested: "int8".to_string(),
                                active: "fp32".to_string(),
                                fell_back_to_fp32: true,
                                fallback_reason: Some(format!(
                                    "加载 {} 失败（{}），已自动回退到 FP32",
                                    INT8_WEIGHTS_FILE,
                                    int8_err.to_user_message()
                                )),
                                weight_file: FP32_WEIGHTS_FILE.to_string(),
                                weight_bytes: len,
                            },
                        )
                    }
                }
            } else {
                let weights_bytes = fs::read(&fp32_path).map_err(|e| {
                    CoreError::Embedding(format!(
                        "无法读取原精度模型权重 {}：{}",
                        fp32_path.display(),
                        e
                    ))
                })?;
                let len = weights_bytes.len() as u64;
                let m = FastCandleBert::load(&weights_bytes, &bert_cfg)?;
                (
                    m,
                    EmbedPrecisionStatus {
                        requested: "int8".to_string(),
                        active: "fp32".to_string(),
                        fell_back_to_fp32: true,
                        fallback_reason: Some(format!(
                            "未找到量化权重 {}，已自动回退到 FP32 原精度模型",
                            int8_path.display()
                        )),
                        weight_file: FP32_WEIGHTS_FILE.to_string(),
                        weight_bytes: len,
                    },
                )
            }
        } else {
            let weights_bytes = fs::read(&fp32_path).map_err(|e| {
                CoreError::Embedding(format!(
                    "无法读取模型权重 {}：{}",
                    fp32_path.display(),
                    e
                ))
            })?;
            let len = weights_bytes.len() as u64;
            let m = FastCandleBert::load(&weights_bytes, &bert_cfg)?;
            (
                m,
                EmbedPrecisionStatus {
                    requested: "fp32".to_string(),
                    active: "fp32".to_string(),
                    fell_back_to_fp32: false,
                    fallback_reason: None,
                    weight_file: FP32_WEIGHTS_FILE.to_string(),
                    weight_bytes: len,
                },
            )
        };

        let avail = rayon::current_num_threads().max(1);
        let worker_threads = avail.min(12);
        let worker_pool = rayon::ThreadPoolBuilder::new()
            .num_threads(worker_threads)
            .build()
            .map_err(|e| CoreError::Embedding(format!("初始化推理线程池失败：{}", e)))?;
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;

        Ok(Self {
            model,
            tokenizer,
            load_ms,
            worker_pool,
            worker_threads,
            precision_status,
        })
    }

    fn embed_profiled(
        &self,
        texts: &[String],
        batch_size: usize,
    ) -> Result<(Vec<Vec<f32>>, EmbedProfileRun)> {
        let total_t0 = Instant::now();
        let n = texts.len();
        let dim = self.model.hidden_size;
        if n == 0 {
            return Ok((
                Vec::new(),
                EmbedProfileRun {
                    dim,
                    ..Default::default()
                },
            ));
        }

        // 1. 并行分词（获取每条文本的精确 token ID 列表）
        let t_tok = Instant::now();
        let tok_chunk = 64usize.max(n.div_ceil(rayon::current_num_threads().max(1)));
        let encoded_chunks: std::result::Result<Vec<Vec<Vec<u32>>>, String> = texts
            .par_chunks(tok_chunk)
            .map(|slice| {
                let refs: Vec<&str> = slice.iter().map(String::as_str).collect();
                let encs = self
                    .tokenizer
                    .encode_batch(refs, true)
                    .map_err(|e| format!("分词失败：{}", e))?;
                Ok(encs.into_iter().map(|e| e.get_ids().to_vec()).collect())
            })
            .collect();
        let all_ids: Vec<Vec<u32>> = encoded_chunks
            .map_err(CoreError::Embedding)?
            .into_iter()
            .flatten()
            .collect();
        let tokenize_ms = t_tok.elapsed().as_secs_f64() * 1000.0;

        // 2. 按精确 token 长度排序 + 按 token 预算（max_tokens_per_batch=2048）紧凑打包
        //    - 短文本（32/64/128 token）保持完整 batch_size（如 16）；
        //    - 长文本（256/512 token）自动拆小批，既消除长尾卡顿，又将峰值内存从数 GB 压至 ~500 MB 以内。
        let t_pad = Instant::now();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_unstable_by_key(|&i| all_ids[i].len());

        let bs = batch_size.max(1);
        const MAX_TOKENS_PER_BATCH: usize = 2048;

        struct PackedBatch {
            orig_indices: Vec<usize>,
            input_ids: Vec<u32>,
            eff_lens: Vec<usize>,
            seq_len: usize,
        }

        let mut batches = Vec::with_capacity(n.div_ceil(bs));
        let mut effective_tokens = 0usize;
        let mut padded_tokens = 0usize;

        let mut cur_group: Vec<usize> = Vec::with_capacity(bs);
        let flush_group = |group: &[usize],
                           batches: &mut Vec<PackedBatch>,
                           eff_acc: &mut usize,
                           pad_acc: &mut usize| {
            if group.is_empty() {
                return;
            }
            let seq_len = group
                .iter()
                .map(|&i| all_ids[i].len())
                .max()
                .unwrap_or(0)
                .max(1);
            let b = group.len();
            let mut input_ids = vec![0u32; b * seq_len];
            let mut eff_lens = Vec::with_capacity(b);
            for (bi, &orig_idx) in group.iter().enumerate() {
                let ids = &all_ids[orig_idx];
                let len = ids.len();
                eff_lens.push(len);
                *eff_acc += len;
                input_ids[bi * seq_len..bi * seq_len + len].copy_from_slice(ids);
            }
            *pad_acc += b * seq_len;
            batches.push(PackedBatch {
                orig_indices: group.to_vec(),
                input_ids,
                eff_lens,
                seq_len,
            });
        };

        for idx in order {
            let len = all_ids[idx].len().max(1);
            let next_count = cur_group.len() + 1;
            // order 升序，当前元素即组内最大长度
            if !cur_group.is_empty()
                && (next_count > bs || next_count * len > MAX_TOKENS_PER_BATCH)
            {
                flush_group(&cur_group, &mut batches, &mut effective_tokens, &mut padded_tokens);
                cur_group.clear();
            }
            cur_group.push(idx);
        }
        flush_group(&cur_group, &mut batches, &mut effective_tokens, &mut padded_tokens);

        // LPT 调度：将重批次（seq_len 大的）排在前面优先调度，消除多核长尾等待
        batches.sort_unstable_by(|a, b| {
            let cost_a = a.orig_indices.len() * a.seq_len * a.seq_len;
            let cost_b = b.orig_indices.len() * b.seq_len * b.seq_len;
            cost_b.cmp(&cost_a)
        });
        let padding_ms = t_pad.elapsed().as_secs_f64() * 1000.0;

        // 3. 多核并行推理：复用预创建的限流线程池（<= 12 worker），避免超线程抖动与峰值内存膨胀
        let t_inf = Instant::now();
        let batch_outputs: Vec<(Vec<usize>, Vec<f32>)> =
            if batches.len() >= 4 && self.worker_threads > 1 {
                self.worker_pool.install(|| {
                    batches
                        .into_par_iter()
                        .map_init(BertScratch::default, |scratch, batch| {
                            let cls = self.model.forward_cls_batch(
                                &batch.input_ids,
                                &batch.eff_lens,
                                batch.seq_len,
                                Parallelism::None,
                                scratch,
                            );
                            (batch.orig_indices, cls)
                        })
                        .collect()
                })
            } else {
                let inner_par = if self.worker_threads > 1 {
                    Parallelism::Rayon(self.worker_threads.min(8))
                } else {
                    Parallelism::None
                };
                let mut scratch = BertScratch::default();
                batches
                    .into_iter()
                    .map(|batch| {
                        let cls = self.model.forward_cls_batch(
                            &batch.input_ids,
                            &batch.eff_lens,
                            batch.seq_len,
                            inner_par,
                            &mut scratch,
                        );
                        (batch.orig_indices, cls)
                    })
                    .collect()
            };
        let inference_ms = t_inf.elapsed().as_secs_f64() * 1000.0;

        // 4. L2 归一化并还原原输入顺序
        let t_norm = Instant::now();
        let mut result = vec![Vec::new(); n];
        for (indices, cls_flat) in batch_outputs {
            for (orig_idx, chunk) in indices.into_iter().zip(cls_flat.chunks_exact(dim)) {
                let mut v = chunk.to_vec();
                l2_normalize_vec(&mut v);
                result[orig_idx] = v;
            }
        }
        let normalize_ms = t_norm.elapsed().as_secs_f64() * 1000.0;

        let stats = EmbedProfileRun {
            total_ms: total_t0.elapsed().as_secs_f64() * 1000.0,
            tokenize_ms,
            padding_ms,
            inference_ms,
            normalize_ms,
            effective_tokens,
            padded_tokens,
            dim,
        };
        Ok((result, stats))
    }
}

/// 在独立 OS 线程上用临时 `current_thread` Tokio 运行时执行异步任务。
///
/// 避免在 `tokio::task::spawn_blocking` 线程池或单线程运行时内调用
/// `tokio::task::block_in_place` 触发 panic，同时保证 `reqwest` 连接池驱动绑定在该临时运行时上。
fn run_blocking_future<T, Fut>(fut: Fut) -> Result<T>
where
    T: Send,
    Fut: std::future::Future<Output = Result<T>> + Send,
{
    std::thread::scope(|s| {
        let handle = s.spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| CoreError::Embedding(format!("初始化异步运行时失败：{}", e)))?;
            rt.block_on(fut)
        });
        match handle.join() {
            Ok(res) => res,
            Err(_) => Err(CoreError::Embedding("异步请求线程异常中止".to_string())),
        }
    })
}

/// 从 HuggingFace / 镜像站下载 Candle 所需的三个模型文件（已存在则跳过）。
pub fn ensure_candle_model_files(cfg: &EmbeddingConfig, model_dir: &Path) -> Result<()> {
    ensure_candle_model_files_with_network(cfg, model_dir, &crate::config::NetworkConfig::default())
}

pub fn ensure_candle_model_files_with_network(
    cfg: &EmbeddingConfig,
    model_dir: &Path,
    net: &crate::config::NetworkConfig,
) -> Result<()> {
    const FILES: &[&str] = &["config.json", "tokenizer.json", "model.safetensors"];
    let missing: Vec<&str> = FILES
        .iter()
        .copied()
        .filter(|f| !model_dir.join(f).exists())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(model_dir)?;
    let endpoint = cfg.hf_endpoint.trim().trim_end_matches('/');
    let base = if endpoint.is_empty() {
        "https://hf-mirror.com"
    } else {
        endpoint
    };

    let download_all = async {
        let client = crate::net::build_http_client(net, std::time::Duration::from_secs(300))
            .map_err(|e| CoreError::Embedding(format!("初始化下载客户端失败：{}", e.to_user_message())))?;
        for file in &missing {
            let url = format!("{}/{}/resolve/main/{}", base, cfg.local_model, file);
            let resp = client.get(&url).send().await.map_err(|e| {
                CoreError::Embedding(format!(
                    "本地向量模型 {} 下载失败（{}）：{}。\n如果下载慢或失败，可在 data/config.yaml 里修改 embedding.hf_endpoint",
                    cfg.local_model, url, e
                ))
            })?;
            if !resp.status().is_success() {
                return Err(CoreError::Embedding(format!(
                    "下载模型文件 {} 返回 HTTP {}（{}）。请检查网络或 embedding.hf_endpoint 设置",
                    file,
                    resp.status(),
                    url
                )));
            }
            let bytes = resp.bytes().await.map_err(|e| {
                CoreError::Embedding(format!("读取模型文件 {} 失败：{}", file, e))
            })?;
            let target = model_dir.join(file);
            let tmp = model_dir.join(format!("{}.tmp", file));
            fs::write(&tmp, &bytes)?;
            fs::rename(&tmp, &target)?;
        }
        Ok(())
    };

    run_blocking_future(download_all)
}

/// 纯 Rust Candle 本地向量化器（支持按需加载与空闲超时自动释放权重内存）。
pub struct CandleEmbedder {
    model_id: String,
    cfg: EmbeddingConfig,
    network: crate::config::NetworkConfig,
    model_dir: PathBuf,
    engine: Mutex<Option<Arc<CandleEngine>>>,
    last_used: Mutex<Option<Instant>>,
}

impl CandleEmbedder {
    pub fn new(cfg: &AppConfig, paths: &Paths) -> Self {
        let model_dir = resolve_candle_model_dir(&cfg.embedding, paths);
        Self {
            model_id: format!("local:{}", cfg.embedding.local_model),
            cfg: cfg.embedding.clone(),
            network: cfg.network.clone(),
            model_dir,
            engine: Mutex::new(None),
            last_used: Mutex::new(None),
        }
    }

    pub fn from_dir(
        model_name: impl Into<String>,
        model_dir: impl Into<PathBuf>,
        batch_size: usize,
    ) -> Self {
        let name = model_name.into();
        let cfg = EmbeddingConfig {
            local_model: name.clone(),
            batch_size: batch_size.max(1),
            ..Default::default()
        };
        Self {
            model_id: format!("local:{}", name),
            cfg,
            network: crate::config::NetworkConfig::default(),
            model_dir: model_dir.into(),
            engine: Mutex::new(None),
            last_used: Mutex::new(None),
        }
    }

    pub fn model_dir(&self) -> &Path {
        &self.model_dir
    }

    pub fn with_precision(mut self, precision: impl Into<String>) -> Self {
        self.cfg.precision = precision.into();
        self
    }

    /// 返回当前已加载模型的精度与回退状态（若尚未加载则返回 `None`）。
    pub fn precision_status(&self) -> Option<EmbedPrecisionStatus> {
        self.engine
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|e| e.precision_status.clone()))
    }

    fn touch_used(&self) {
        if let Ok(mut g) = self.last_used.lock() {
            *g = Some(Instant::now());
        }
    }

    /// 显式预加载模型并返回加载耗时（毫秒），便于基准测试分离冷加载与推理耗时。
    pub fn preload_ms(&self) -> Result<f64> {
        let eng = self.get_engine()?;
        Ok(eng.load_ms)
    }

    /// 返回当前推理线程池的并行线程数。
    pub fn rayon_threads(&self) -> usize {
        self.engine
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|e| e.worker_threads))
            .unwrap_or_else(|| rayon::current_num_threads().min(12).max(1))
    }

    /// 带分阶段计时的批量向量化接口（支持覆盖 `batch_size`）。
    pub fn embed_documents_profiled(
        &self,
        texts: &[String],
        batch_size: Option<usize>,
    ) -> Result<(Vec<Vec<f32>>, EmbedProfileRun)> {
        let eng = self.get_engine()?;
        let bs = batch_size.unwrap_or(self.cfg.batch_size).max(1);
        let res = eng.embed_profiled(texts, bs)?;
        self.touch_used();
        Ok(res)
    }

    fn get_engine(&self) -> Result<Arc<CandleEngine>> {
        let mut guard = self
            .engine
            .lock()
            .map_err(|_| CoreError::Embedding("模型锁异常".to_string()))?;
        if let Some(eng) = guard.as_ref() {
            self.touch_used();
            return Ok(Arc::clone(eng));
        }
        ensure_candle_model_files_with_network(&self.cfg, &self.model_dir, &self.network)?;
        let requested = EmbedPrecision::parse(&self.cfg.precision);
        let eng = Arc::new(CandleEngine::load_from_dir_with_precision(
            &self.model_dir,
            requested,
        )?);
        *guard = Some(Arc::clone(&eng));
        self.touch_used();
        Ok(eng)
    }
}

impl Embedder for CandleEmbedder {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn is_remote(&self) -> bool {
        false
    }

    fn is_loaded(&self) -> bool {
        self.engine
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
    }

    fn unload(&self) -> bool {
        let dropped = self
            .engine
            .lock()
            .map(|mut g| g.take().is_some())
            .unwrap_or(false);
        if dropped {
            if let Ok(mut ts) = self.last_used.lock() {
                *ts = None;
            }
        }
        dropped
    }

    fn unload_if_idle(&self, timeout: Duration) -> bool {
        if timeout.is_zero() {
            return false;
        }
        let idle = self
            .last_used
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|t| t.elapsed() >= timeout);
        if !idle {
            return false;
        }
        self.unload()
    }

    fn embed_documents(
        &self,
        texts: &[String],
        mut on_progress: Option<EmbedProgress<'_>>,
    ) -> Result<Vec<Vec<f32>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let engine = self.get_engine()?;
        let bs = self.cfg.batch_size.max(1);
        let (vecs, _) = engine.embed_profiled(texts, bs)?;
        self.touch_used();
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(texts.len(), texts.len());
        }
        Ok(vecs)
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let engine = self.get_engine()?;
        let owned = [text.to_string()];
        let (mut vecs, _) = engine.embed_profiled(&owned, 1)?;
        self.touch_used();
        vecs.pop()
            .ok_or_else(|| CoreError::Embedding("查询向量化返回空结果".to_string()))
    }
}

/// OpenAI 兼容远程 Embedding 接口。
pub struct ApiEmbedder {
    model_id: String,
    cfg: EmbeddingConfig,
    network: crate::config::NetworkConfig,
}

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: &'a [&'a str],
}

#[derive(Deserialize)]
struct EmbedResponse {
    data: Vec<EmbedItem>,
}

#[derive(Deserialize)]
struct EmbedItem {
    index: usize,
    embedding: Vec<f32>,
}

impl ApiEmbedder {
    pub fn new(cfg: &AppConfig) -> Self {
        let e = &cfg.embedding;
        Self {
            model_id: format!("api:{}:{}", e.base_url, e.model),
            cfg: e.clone(),
            network: cfg.network.clone(),
        }
    }

    fn embed_slice(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let url = format!("{}/embeddings", self.cfg.base_url.trim_end_matches('/'));
        let key = if self.cfg.api_key.is_empty() {
            "not-needed"
        } else {
            self.cfg.api_key.as_str()
        };
        let req_body = EmbedRequest {
            model: &self.cfg.model,
            input: texts,
        };
        let fut = async {
            let client =
                crate::net::build_http_client(&self.network, std::time::Duration::from_secs(120))
                    .map_err(|e| {
                        CoreError::Embedding(format!(
                            "初始化远程向量客户端失败：{}",
                            e.to_user_message()
                        ))
                    })?;
            let resp = client
                .post(&url)
                .bearer_auth(key)
                .json(&req_body)
                .send()
                .await
                .map_err(|e| CoreError::Embedding(format!("连不上远程向量服务（{}）：{}", url, e)))?;
            let status = resp.status();
            if !status.is_success() {
                let body = resp.text().await.unwrap_or_default();
                let preview: String = body.chars().take(200).collect();
                return Err(CoreError::Embedding(format!(
                    "远程向量接口返回 HTTP {}：{}",
                    status.as_u16(),
                    preview
                )));
            }
            let mut parsed: EmbedResponse = resp
                .json()
                .await
                .map_err(|e| CoreError::Embedding(format!("解析向量响应失败：{}", e)))?;
            parsed.data.sort_by_key(|d| d.index);
            Ok(parsed
                .data
                .into_iter()
                .map(|mut d| {
                    l2_normalize_vec(&mut d.embedding);
                    d.embedding
                })
                .collect())
        };

        run_blocking_future(fut)
    }
}

impl Embedder for ApiEmbedder {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn is_remote(&self) -> bool {
        true
    }

    fn embed_documents(
        &self,
        texts: &[String],
        mut on_progress: Option<EmbedProgress<'_>>,
    ) -> Result<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        let batch = self.cfg.batch_size.max(1);
        for chunk in texts.chunks(batch) {
            let refs: Vec<&str> = chunk.iter().map(String::as_str).collect();
            out.extend(self.embed_slice(&refs)?);
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(out.len(), texts.len());
            }
        }
        Ok(out)
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        let mut res = self.embed_slice(&[text])?;
        res.pop()
            .ok_or_else(|| CoreError::Embedding("远程向量接口返回空列表".to_string()))
    }
}

pub fn create_embedder(cfg: &AppConfig, paths: &Paths) -> Arc<dyn Embedder> {
    if cfg.embedding.provider == "local" {
        Arc::new(CandleEmbedder::new(cfg, paths))
    } else {
        Arc::new(ApiEmbedder::new(cfg))
    }
}

/// 将 `model.safetensors` 中的词表嵌入与 Encoder 线性层权重按行对称量化为 INT8（`U8 = i8 + 128` + `F32 .scale`），
/// 原子写入 `model_int8.safetensors`（保留原 `model.safetensors` 作为回退基线）。
pub fn quantize_fp32_safetensors_to_int8(
    model_dir: &Path,
    dst_override: Option<&Path>,
) -> Result<QuantizationReport> {
    let src_path = model_dir.join(FP32_WEIGHTS_FILE);
    let dst_path = dst_override
        .map(Path::to_path_buf)
        .unwrap_or_else(|| model_dir.join(INT8_WEIGHTS_FILE));
    let src_bytes_vec = fs::read(&src_path).map_err(|e| {
        CoreError::Embedding(format!(
            "读取源 FP32 权重 {} 失败：{}",
            src_path.display(),
            e
        ))
    })?;
    let src_bytes = src_bytes_vec.len() as u64;
    let tensors = candle_core::safetensors::load_buffer(&src_bytes_vec, &Device::Cpu)
        .map_err(|e| CoreError::Embedding(format!("解析源 safetensors 失败：{}", e)))?;

    let mut out_tensors: HashMap<String, Tensor> = HashMap::new();
    let mut quantized_tensors = 0usize;
    let mut preserved_fp32_tensors = 0usize;

    for (key, tensor) in tensors {
        let should_quantize = key.ends_with(".weight")
            && tensor.rank() == 2
            && !key.contains("LayerNorm")
            && !key.contains("position_embeddings")
            && !key.contains("token_type_embeddings");

        if should_quantize {
            let (rows, cols) = tensor
                .dims2()
                .map_err(|e| CoreError::Embedding(format!("读取张量 {} 维度失败：{}", key, e)))?;
            let f32_t = if tensor.dtype() == DType::F32 {
                tensor.contiguous()
            } else {
                tensor.to_dtype(DType::F32).and_then(|x| x.contiguous())
            }
            .map_err(|e| CoreError::Embedding(format!("转换张量 {} 为 F32 失败：{}", key, e)))?;
            let vals = f32_t
                .flatten_all()
                .and_then(|f| f.to_vec1::<f32>())
                .map_err(|e| CoreError::Embedding(format!("读取张量 {} 数据失败：{}", key, e)))?;

            let mut u8_data = vec![128u8; rows * cols];
            let mut scales = vec![1.0f32; rows];
            for r in 0..rows {
                let row = &vals[r * cols..(r + 1) * cols];
                let mut max_abs = 0.0f32;
                for &v in row {
                    let a = v.abs();
                    if a > max_abs {
                        max_abs = a;
                    }
                }
                let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 1.0 };
                scales[r] = scale;
                let inv = 1.0 / scale;
                let dst_row = &mut u8_data[r * cols..(r + 1) * cols];
                for (o, &v) in dst_row.iter_mut().zip(row.iter()) {
                    let q = (v * inv).round().clamp(-127.0, 127.0) as i16;
                    *o = (q + 128) as u8;
                }
            }
            let q_tensor = Tensor::from_vec(u8_data, (rows, cols), &Device::Cpu)
                .map_err(|e| CoreError::Embedding(format!("构造量化张量 {} 失败：{}", key, e)))?;
            let s_tensor = Tensor::from_vec(scales, rows, &Device::Cpu).map_err(|e| {
                CoreError::Embedding(format!("构造 scale 张量 {}.scale 失败：{}", key, e))
            })?;
            out_tensors.insert(format!("{}.scale", key), s_tensor);
            out_tensors.insert(key, q_tensor);
            quantized_tensors += 1;
        } else {
            let kept = if tensor.dtype() == DType::F32 {
                tensor.contiguous()
            } else {
                tensor.to_dtype(DType::F32).and_then(|x| x.contiguous())
            }
            .map_err(|e| CoreError::Embedding(format!("保留张量 {} 失败：{}", key, e)))?;
            out_tensors.insert(key, kept);
            preserved_fp32_tensors += 1;
        }
    }

    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = dst_path.with_extension("safetensors.tmp");
    candle_core::safetensors::save(&out_tensors, &tmp)
        .map_err(|e| CoreError::Embedding(format!("写出量化 safetensors 失败：{}", e)))?;
    fs::rename(&tmp, &dst_path)?;
    let dst_bytes = fs::metadata(&dst_path)?.len();

    let compression_ratio = if dst_bytes > 0 {
        ((src_bytes as f64 / dst_bytes as f64) * 100.0).round() / 100.0
    } else {
        0.0
    };

    Ok(QuantizationReport {
        src_path: src_path.to_string_lossy().to_string(),
        dst_path: dst_path.to_string_lossy().to_string(),
        src_bytes,
        dst_bytes,
        compression_ratio,
        quantized_tensors,
        preserved_fp32_tensors,
    })
}

/// 评测 INT8 向量与原 FP32 向量在余弦相似度及旧 FP32 索引 Recall@K 上的一致性。
pub fn evaluate_quantization_compatibility(
    fp32_vecs: &[Vec<f32>],
    int8_vecs: &[Vec<f32>],
    top_k: usize,
) -> IndexCompatibilityReport {
    let n = fp32_vecs.len().min(int8_vecs.len());
    if n == 0 {
        return IndexCompatibilityReport {
            samples: 0,
            top_k,
            min_cosine: 0.0,
            mean_cosine: 0.0,
            recall_at_k: 0.0,
            old_index_compatible: false,
        };
    }

    let dot = |a: &[f32], b: &[f32]| -> f64 {
        a.iter()
            .zip(b.iter())
            .map(|(&x, &y)| (x as f64) * (y as f64))
            .sum()
    };

    let mut min_cos = f64::INFINITY;
    let mut sum_cos = 0.0f64;
    for i in 0..n {
        let c = dot(&fp32_vecs[i], &int8_vecs[i]);
        if c < min_cos {
            min_cos = c;
        }
        sum_cos += c;
    }
    let mean_cos = sum_cos / (n as f64);

    // 用 INT8 查询向量检索旧 FP32 索引，与 FP32 查询向量检索旧 FP32 索引对比 Recall@K
    let k = top_k.max(1).min(n);
    let mut recall_sum = 0.0f64;
    for q_idx in 0..n {
        let mut base_rank: Vec<(usize, f64)> = (0..n)
            .map(|d| (d, dot(&fp32_vecs[q_idx], &fp32_vecs[d])))
            .collect();
        base_rank.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let base_top: std::collections::HashSet<usize> =
            base_rank.into_iter().take(k).map(|(i, _)| i).collect();

        let mut int8_rank: Vec<(usize, f64)> = (0..n)
            .map(|d| (d, dot(&int8_vecs[q_idx], &fp32_vecs[d])))
            .collect();
        int8_rank.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let hits = int8_rank
            .into_iter()
            .take(k)
            .filter(|(i, _)| base_top.contains(i))
            .count();
        recall_sum += hits as f64 / k as f64;
    }
    let recall_at_k = recall_sum / (n as f64);

    let r4 = |v: f64| (v * 10000.0).round() / 10000.0;
    let old_index_compatible = min_cos >= 0.95 && recall_at_k >= 0.90;

    IndexCompatibilityReport {
        samples: n,
        top_k: k,
        min_cosine: r4(min_cos),
        mean_cosine: r4(mean_cos),
        recall_at_k: r4(recall_at_k),
        old_index_compatible,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn api_embedder_works_inside_spawn_blocking_and_current_thread_runtime() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    { "index": 0, "embedding": [3.0, 4.0] }
                ]
            })))
            .mount(&server)
            .await;

        let mut cfg = AppConfig::default();
        cfg.embedding.provider = "api".to_string();
        cfg.embedding.base_url = format!("{}/v1", server.uri());
        cfg.embedding.model = "test-embed".to_string();
        cfg.embedding.api_key = "test-key".to_string();

        let embedder = Arc::new(ApiEmbedder::new(&cfg));

        // 1. 直接在 current_thread 运行时内调用（原 block_in_place 会 panic）
        let q = embedder.embed_query("周末去公园").unwrap();
        assert_eq!(q.len(), 2);
        assert!((q[0] - 0.6).abs() < 1e-5);
        assert!((q[1] - 0.8).abs() < 1e-5);

        // 2. 在 spawn_blocking 线程池内调用（与 build.rs 向量化路径一致，原 block_in_place 会 panic）
        let emb_clone = Arc::clone(&embedder);
        let docs = tokio::task::spawn_blocking(move || {
            emb_clone.embed_documents(&["你好世界".to_string()], None)
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(docs.len(), 1);
        assert!((docs[0][0] - 0.6).abs() < 1e-5);
        assert!((docs[0][1] - 0.8).abs() < 1e-5);
    }

    fn build_synthetic_tiny_bert(dir: &Path) {
        let h = 16usize;
        let inter = 32usize;
        let layers = 2usize;
        let vocab = 32usize;
        let max_pos = 32usize;

        fs::write(
            dir.join("config.json"),
            serde_json::json!({
                "hidden_size": h,
                "num_hidden_layers": layers,
                "num_attention_heads": 2,
                "intermediate_size": inter,
                "max_position_embeddings": max_pos,
                "layer_norm_eps": 1e-12
            })
            .to_string(),
        )
        .unwrap();

        let mut vocab_map = serde_json::Map::new();
        for (idx, tok) in [
            "[PAD]", "[UNK]", "[CLS]", "[SEP]", "周", "末", "去", "西", "湖", "骑", "车", "吃",
            "火", "锅", "看", "日", "落", "咖", "啡", "旅", "行", "音", "乐", "电", "影", "桂",
            "花", "糕", "散", "步", "猫", "狗",
        ]
        .iter()
        .enumerate()
        {
            vocab_map.insert((*tok).to_string(), serde_json::json!(idx));
        }
        let tokenizer_json = serde_json::json!({
            "version": "1.0",
            "truncation": null,
            "padding": null,
            "added_tokens": [],
            "normalizer": null,
            "pre_tokenizer": { "type": "Whitespace" },
            "post_processor": null,
            "decoder": null,
            "model": {
                "type": "WordLevel",
                "vocab": vocab_map,
                "unk_token": "[UNK]"
            }
        });
        fs::write(dir.join("tokenizer.json"), tokenizer_json.to_string()).unwrap();

        let mut seed = 0x1234_5678u64;
        let mut next_vec = |len: usize, scale: f32| -> Vec<f32> {
            (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    let u = ((seed >> 33) as f32) / (u32::MAX as f32);
                    (u * 2.0 - 1.0) * scale
                })
                .collect()
        };

        let mut tensors: HashMap<String, Tensor> = HashMap::new();
        tensors.insert(
            "embeddings.word_embeddings.weight".into(),
            Tensor::from_vec(next_vec(vocab * h, 0.5), (vocab, h), &Device::Cpu).unwrap(),
        );
        tensors.insert(
            "embeddings.position_embeddings.weight".into(),
            Tensor::from_vec(next_vec(max_pos * h, 0.2), (max_pos, h), &Device::Cpu).unwrap(),
        );
        tensors.insert(
            "embeddings.token_type_embeddings.weight".into(),
            Tensor::from_vec(next_vec(2 * h, 0.1), (2, h), &Device::Cpu).unwrap(),
        );
        tensors.insert(
            "embeddings.LayerNorm.weight".into(),
            Tensor::from_vec(vec![1.0f32; h], h, &Device::Cpu).unwrap(),
        );
        tensors.insert(
            "embeddings.LayerNorm.bias".into(),
            Tensor::from_vec(vec![0.0f32; h], h, &Device::Cpu).unwrap(),
        );

        for i in 0..layers {
            let p = format!("encoder.layer.{}", i);
            for (suffix, rows, cols) in [
                ("attention.self.query", h, h),
                ("attention.self.key", h, h),
                ("attention.self.value", h, h),
                ("attention.output.dense", h, h),
                ("intermediate.dense", inter, h),
                ("output.dense", h, inter),
            ] {
                tensors.insert(
                    format!("{}.{}.weight", p, suffix),
                    Tensor::from_vec(next_vec(rows * cols, 0.3), (rows, cols), &Device::Cpu)
                        .unwrap(),
                );
                tensors.insert(
                    format!("{}.{}.bias", p, suffix),
                    Tensor::from_vec(next_vec(rows, 0.05), rows, &Device::Cpu).unwrap(),
                );
            }
            for ln in ["attention.output.LayerNorm", "output.LayerNorm"] {
                tensors.insert(
                    format!("{}.{}.weight", p, ln),
                    Tensor::from_vec(vec![1.0f32; h], h, &Device::Cpu).unwrap(),
                );
                tensors.insert(
                    format!("{}.{}.bias", p, ln),
                    Tensor::from_vec(vec![0.0f32; h], h, &Device::Cpu).unwrap(),
                );
            }
        }

        candle_core::safetensors::save(&tensors, dir.join(FP32_WEIGHTS_FILE)).unwrap();
    }

    #[test]
    fn candle_int8_quantization_old_index_compat_and_fp32_fallback() {
        let dir = tempfile::tempdir().unwrap();
        build_synthetic_tiny_bert(dir.path());

        let samples: Vec<String> = vec![
            "周 末 去 西 湖 骑 车".into(),
            "吃 火 锅 看 日 落".into(),
            "喝 咖 啡 聊 旅 行".into(),
            "听 音 乐 看 电 影".into(),
            "桂 花 糕 散 步 猫 狗".into(),
            "西 湖 日 落 散 步".into(),
        ];

        // 1. 缺失 INT8 权重时，请求 int8 必须安全自动回退到 FP32，绝不报错
        let fallback_emb = CandleEmbedder::from_dir("tiny-bert", dir.path(), 4).with_precision("int8");
        let fb_vecs = fallback_emb.embed_documents(&samples, None).unwrap();
        let fb_status = fallback_emb.precision_status().unwrap();
        assert_eq!(fb_status.requested, "int8");
        assert_eq!(fb_status.active, "fp32");
        assert!(fb_status.fell_back_to_fp32);
        assert!(fb_status.fallback_reason.is_some());

        // 2. 执行 FP32 -> INT8 量化并验证体积压缩
        let q_rep = quantize_fp32_safetensors_to_int8(dir.path(), None).unwrap();
        assert!(q_rep.dst_bytes < q_rep.src_bytes);
        assert!(q_rep.quantized_tensors >= 13);

        // 3. 分别加载 FP32 与 INT8 模型并对同一批样本做向量化与旧索引兼容评测
        let fp32_emb = CandleEmbedder::from_dir("tiny-bert", dir.path(), 4).with_precision("fp32");
        let int8_emb = CandleEmbedder::from_dir("tiny-bert", dir.path(), 4).with_precision("int8");

        let fp32_vecs = fp32_emb.embed_documents(&samples, None).unwrap();
        let int8_vecs = int8_emb.embed_documents(&samples, None).unwrap();

        assert_eq!(fp32_vecs, fb_vecs);
        let int8_status = int8_emb.precision_status().unwrap();
        assert_eq!(int8_status.active, "int8");
        assert!(!int8_status.fell_back_to_fp32);

        let compat = evaluate_quantization_compatibility(&fp32_vecs, &int8_vecs, 4);
        assert!(compat.min_cosine > 0.99, "min_cosine={}", compat.min_cosine);
        assert!(compat.recall_at_k >= 0.95, "recall={}", compat.recall_at_k);
        assert!(compat.old_index_compatible);

        // 4. 损坏 model_int8.safetensors 时同样自动回退到 FP32
        fs::write(dir.path().join(INT8_WEIGHTS_FILE), b"corrupted-safetensors").unwrap();
        let corrupt_emb = CandleEmbedder::from_dir("tiny-bert", dir.path(), 4).with_precision("int8");
        let recovered = corrupt_emb.embed_documents(&samples, None).unwrap();
        assert_eq!(recovered, fp32_vecs);
        let c_status = corrupt_emb.precision_status().unwrap();
        assert_eq!(c_status.active, "fp32");
        assert!(c_status.fell_back_to_fp32);
    }
}
