//! Pluggable offline ASR inference layer (pure-Rust DSP + dynamic ONNX Runtime & llama.cpp).
//! Designed cleanly with zero Win32 UI coupling for future cross-platform portability.

pub mod fun_asr_nano;
pub mod gguf_embd;
pub mod llama_ffi;
pub mod mel;
pub mod paraformer;
pub mod qwen3;
pub mod sensevoice;

use half::f16;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use ort::value::{DynValue, TensorElementType, ValueType};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub struct AsrResult {
    pub text: String,
    pub latency_sec: f32,
}

pub trait AsrEngine: Send {
    fn model_id(&self) -> &str;
    fn transcribe(
        &mut self,
        audio_16k: &[f32],
        language: &str,
        context: &str,
    ) -> Result<AsrResult, String>;
}

static ORT_INIT: OnceLock<Result<(), String>> = OnceLock::new();

/// Initialize ONNX Runtime once from `runtime_dir/onnxruntime.dll` (or platform equivalent).
pub fn ensure_ort_initialized(runtime_dir: &Path) -> Result<(), String> {
    let res = ORT_INIT.get_or_init(|| {
        #[cfg(windows)]
        let dll_name = "onnxruntime.dll";
        #[cfg(target_os = "macos")]
        let dll_name = "libonnxruntime.dylib";
        #[cfg(all(not(windows), not(target_os = "macos")))]
        let dll_name = "libonnxruntime.so";

        let dll_path = runtime_dir.join(dll_name);
        if !dll_path.is_file() {
            return Err(format!("缺少 ONNX Runtime 动态库: {}", dll_path.display()));
        }

        #[cfg(windows)]
        {
            use windows::core::{HSTRING, PCWSTR};
            use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
            let h = HSTRING::from(runtime_dir.as_os_str());
            unsafe {
                let _ = SetDllDirectoryW(PCWSTR(h.as_ptr()));
            }
        }

        ort::init_from(&dll_path)
            .map_err(|e| format!("初始化 ONNX Runtime 失败: {e}"))?
            .commit();
        Ok(())
    });
    match res {
        Ok(()) => Ok(()),
        Err(e) => Err(e.clone()),
    }
}

/// Build an ONNX Runtime session preferring DirectML when `use_gpu` is true, with clean CPU fallback.
/// Returns `(session, dml_active)`.
pub fn build_ort_session(
    runtime_dir: &Path,
    model_path: &Path,
    use_gpu: bool,
) -> Result<(Session, bool), String> {
    ensure_ort_initialized(runtime_dir)?;
    if !model_path.is_file() {
        return Err(format!("缺少模型文件: {}", model_path.display()));
    }

    if use_gpu {
        let attempt = (|| -> ort::Result<Session> {
            Session::builder()?
                .with_optimization_level(GraphOptimizationLevel::Level3)?
                .with_config_entry("session.intra_op.allow_spinning", "0")?
                .with_config_entry("session.inter_op.allow_spinning", "0")?
                .with_execution_providers([
                    ort::ep::DirectML::default().build(),
                    ort::ep::CPU::default().build(),
                ])?
                .commit_from_file(model_path)
        })();
        if let Ok(sess) = attempt {
            return Ok((sess, true));
        }
    }

    let sess = Session::builder()
        .map_err(|e| format!("创建 ONNX SessionBuilder 失败: {e}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|e| e.to_string())?
        .with_config_entry("session.intra_op.allow_spinning", "0")
        .map_err(|e| e.to_string())?
        .with_config_entry("session.inter_op.allow_spinning", "0")
        .map_err(|e| e.to_string())?
        .with_execution_providers([ort::ep::CPU::default().build()])
        .map_err(|e| e.to_string())?
        .commit_from_file(model_path)
        .map_err(|e| format!("加载 ONNX 模型 {} 失败: {e}", model_path.display()))?;
    Ok((sess, false))
}

pub fn session_first_input_is_f16(sess: &Session) -> bool {
    if let Some(inp) = sess.inputs().first() {
        if let ValueType::Tensor { ty, .. } = inp.dtype() {
            return *ty == TensorElementType::Float16;
        }
    }
    false
}

pub fn extract_f32_or_f16(val: &DynValue) -> Result<(Vec<i64>, Vec<f32>), String> {
    if let Ok((shape, data)) = val.try_extract_tensor::<f32>() {
        return Ok((shape.iter().copied().collect(), data.to_vec()));
    }
    if let Ok((shape, data)) = val.try_extract_tensor::<f16>() {
        return Ok((
            shape.iter().copied().collect(),
            data.iter().map(|v| v.to_f32()).collect(),
        ));
    }
    Err("无法提取 ONNX 输出张量 (既非 f32 也非 f16)".into())
}

/// Load a built-in ASR engine by model ID from `model_dir`.
pub fn load_engine_for_model(
    model_id: &str,
    model_dir: &Path,
    runtime_dir: &Path,
    use_gpu: bool,
) -> Result<Box<dyn AsrEngine>, String> {
    match model_id {
        "qwen3-asr-1.7b-q5" | "qwen3-asr-1.7b-q4" => {
            let eng = qwen3::Qwen3AsrEngine::load(model_id, model_dir, runtime_dir, use_gpu)?;
            Ok(Box::new(eng))
        }
        "sensevoice-small" => {
            let eng =
                sensevoice::SenseVoiceEngine::load(model_id, model_dir, runtime_dir, use_gpu)?;
            Ok(Box::new(eng))
        }
        "fun-asr-nano" => {
            let eng =
                fun_asr_nano::FunAsrNanoEngine::load(model_id, model_dir, runtime_dir, use_gpu)?;
            Ok(Box::new(eng))
        }
        "paraformer" => {
            let eng =
                paraformer::ParaformerEngine::load(model_id, model_dir, runtime_dir, use_gpu)?;
            Ok(Box::new(eng))
        }
        other => Err(format!("未知模型 ID: {other}")),
    }
}

/// Find a file by exact name inside `dir` up to depth 3 (handles nested zip extraction folders cleanly).
pub fn find_file_in_dir(dir: &Path, filename: &str) -> Option<PathBuf> {
    find_file_recursive(dir, filename, 3)
}

fn find_file_recursive(dir: &Path, filename: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(filename);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, filename, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}
