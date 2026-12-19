//! Dynamic FFI bindings to `llama.dll` + `ggml.dll` (with automatic Vulkan / CPU backend loading).
//! C ABI structs match the prebuilt llama.cpp runtime DLLs in `runtime/`.

#![allow(non_camel_case_types, dead_code)]

use libloading::Library;
use std::ffi::{c_char, c_float, c_int, c_void, CString};
use std::path::Path;
use std::sync::OnceLock;

pub type LlamaToken = i32;
pub type LlamaPos = i32;
pub type LlamaSeqId = i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaModelParams {
    pub devices: *mut *mut c_void,
    pub tensor_buft_overrides: *const c_void,
    pub n_gpu_layers: i32,
    pub split_mode: i32,
    pub load_mode: i32,
    pub main_gpu: i32,
    pub tensor_split: *const c_float,
    pub progress_callback: Option<unsafe extern "C" fn(c_float, *mut c_void) -> bool>,
    pub progress_callback_user_data: *mut c_void,
    pub kv_overrides: *const c_void,
    pub vocab_only: bool,
    pub check_tensors: bool,
    pub use_extra_bufts: bool,
    pub no_host: bool,
    pub no_alloc: bool,
    pub load_mtp: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaContextParams {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    pub n_seq_max: u32,
    pub n_rs_seq: u32,
    pub n_outputs_max: u32,
    pub n_outputs_max_per_seq: u32,
    pub n_threads: i32,
    pub n_threads_batch: i32,
    pub ctx_type: i32,
    pub rope_scaling_type: i32,
    pub pooling_type: i32,
    pub attention_type: i32,
    pub flash_attn_type: i32,
    pub rope_freq_base: c_float,
    pub rope_freq_scale: c_float,
    pub yarn_ext_factor: c_float,
    pub yarn_attn_factor: c_float,
    pub yarn_beta_fast: c_float,
    pub yarn_beta_slow: c_float,
    pub yarn_orig_ctx: u32,
    pub defrag_thold: c_float,
    pub cb_eval: *mut c_void,
    pub cb_eval_user_data: *mut c_void,
    pub type_k: i32,
    pub type_v: i32,
    pub abort_callback: *mut c_void,
    pub abort_callback_data: *mut c_void,
    pub embeddings: bool,
    pub offload_kqv: bool,
    pub no_perf: bool,
    pub op_offload: bool,
    pub swa_full: bool,
    pub kv_unified: bool,
    pub samplers: *mut c_void,
    pub n_samplers: usize,
    pub ctx_other: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaSamplerChainParams {
    pub no_perf: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaBatchRaw {
    pub n_tokens: i32,
    pub token: *mut LlamaToken,
    pub embd: *mut c_float,
    pub pos: *mut LlamaPos,
    pub n_seq_id: *mut i32,
    pub seq_id: *mut *mut LlamaSeqId,
    pub logits: *mut i8,
}

type FnLogSet = unsafe extern "C" fn(
    Option<unsafe extern "C" fn(c_int, *const c_char, *mut c_void)>,
    *mut c_void,
);
type FnVoid = unsafe extern "C" fn();
type FnModelDefaultParams = unsafe extern "C" fn() -> LlamaModelParams;
type FnModelLoad = unsafe extern "C" fn(*const c_char, LlamaModelParams) -> *mut c_void;
type FnPtrVoid = unsafe extern "C" fn(*mut c_void);
type FnModelGetVocab = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnModelNEmbd = unsafe extern "C" fn(*mut c_void) -> i32;
type FnCtxDefaultParams = unsafe extern "C" fn() -> LlamaContextParams;
type FnInitFromModel = unsafe extern "C" fn(*mut c_void, LlamaContextParams) -> *mut c_void;
type FnBatchInit = unsafe extern "C" fn(i32, i32, i32) -> LlamaBatchRaw;
type FnBatchFree = unsafe extern "C" fn(LlamaBatchRaw);
type FnBatchGetOne = unsafe extern "C" fn(*mut LlamaToken, i32) -> LlamaBatchRaw;
type FnDecode = unsafe extern "C" fn(*mut c_void, LlamaBatchRaw) -> i32;
type FnTokenize =
    unsafe extern "C" fn(*mut c_void, *const c_char, i32, *mut LlamaToken, i32, bool, bool) -> i32;
type FnVocabEos = unsafe extern "C" fn(*mut c_void) -> LlamaToken;
type FnTokenToPiece =
    unsafe extern "C" fn(*mut c_void, LlamaToken, *mut c_char, i32, i32, bool) -> c_int;
type FnGetMemory = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnMemoryClear = unsafe extern "C" fn(*mut c_void, bool);
type FnSamplerChainDefault = unsafe extern "C" fn() -> LlamaSamplerChainParams;
type FnSamplerChainInit = unsafe extern "C" fn(LlamaSamplerChainParams) -> *mut c_void;
type FnSamplerChainAdd = unsafe extern "C" fn(*mut c_void, *mut c_void);
type FnSamplerInitGreedy = unsafe extern "C" fn() -> *mut c_void;
type FnSamplerInitDist = unsafe extern "C" fn(u32) -> *mut c_void;
type FnSamplerInitTemp = unsafe extern "C" fn(c_float) -> *mut c_void;
type FnSamplerInitTopK = unsafe extern "C" fn(i32) -> *mut c_void;
type FnSamplerSample = unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> LlamaToken;

pub struct LlamaApi {
    _ggml_base: Library,
    _ggml: Library,
    _llama: Library,
    pub model_default_params: FnModelDefaultParams,
    pub model_load_from_file: FnModelLoad,
    pub model_free: FnPtrVoid,
    pub model_get_vocab: FnModelGetVocab,
    pub model_n_embd: FnModelNEmbd,
    pub context_default_params: FnCtxDefaultParams,
    pub init_from_model: FnInitFromModel,
    pub free: FnPtrVoid,
    pub batch_init: FnBatchInit,
    pub batch_free: FnBatchFree,
    pub batch_get_one: FnBatchGetOne,
    pub decode: FnDecode,
    pub tokenize: FnTokenize,
    pub vocab_eos: FnVocabEos,
    pub token_to_piece: FnTokenToPiece,
    pub get_memory: FnGetMemory,
    pub memory_clear: FnMemoryClear,
    pub sampler_chain_default_params: FnSamplerChainDefault,
    pub sampler_chain_init: FnSamplerChainInit,
    pub sampler_chain_add: FnSamplerChainAdd,
    pub sampler_init_greedy: FnSamplerInitGreedy,
    pub sampler_init_dist: FnSamplerInitDist,
    pub sampler_init_temp: FnSamplerInitTemp,
    pub sampler_init_top_k: FnSamplerInitTopK,
    pub sampler_sample: FnSamplerSample,
    pub sampler_free: FnPtrVoid,
}

unsafe impl Send for LlamaApi {}
unsafe impl Sync for LlamaApi {}

static LLAMA_API: OnceLock<Result<LlamaApi, String>> = OnceLock::new();

unsafe extern "C" fn silent_log_cb(_level: c_int, _msg: *const c_char, _user: *mut c_void) {}

pub fn get_llama_api(runtime_dir: &Path) -> Result<&'static LlamaApi, String> {
    let res = LLAMA_API.get_or_init(|| load_llama_api(runtime_dir));
    match res {
        Ok(api) => Ok(api),
        Err(e) => Err(e.clone()),
    }
}

fn load_llama_api(runtime_dir: &Path) -> Result<LlamaApi, String> {
    if !runtime_dir.is_dir() {
        return Err(format!("缺少推理运行库目录: {}", runtime_dir.display()));
    }

    let orig_cwd = std::env::current_dir().ok();
    let _ = std::env::set_current_dir(runtime_dir);

    #[cfg(windows)]
    {
        use windows::core::{HSTRING, PCWSTR};
        use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
        let h = HSTRING::from(runtime_dir.as_os_str());
        unsafe {
            let _ = SetDllDirectoryW(PCWSTR(h.as_ptr()));
        }
    }

    let res = unsafe { load_llama_symbols(runtime_dir) };

    if let Some(dir) = orig_cwd {
        let _ = std::env::set_current_dir(dir);
    }
    res
}

unsafe fn load_llama_symbols(runtime_dir: &Path) -> Result<LlamaApi, String> {
    #[cfg(windows)]
    let (ggml_base_name, ggml_name, llama_name) = ("ggml-base.dll", "ggml.dll", "llama.dll");
    #[cfg(target_os = "macos")]
    let (ggml_base_name, ggml_name, llama_name) =
        ("libggml-base.dylib", "libggml.dylib", "libllama.dylib");
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let (ggml_base_name, ggml_name, llama_name) = ("libggml-base.so", "libggml.so", "libllama.so");

    let ggml_base = Library::new(runtime_dir.join(ggml_base_name))
        .map_err(|e| format!("加载 {ggml_base_name} 失败: {e}"))?;
    let ggml = Library::new(runtime_dir.join(ggml_name))
        .map_err(|e| format!("加载 {ggml_name} 失败: {e}"))?;
    let llama = Library::new(runtime_dir.join(llama_name))
        .map_err(|e| format!("加载 {llama_name} 失败: {e}"))?;

    let log_set: FnLogSet = *llama
        .get::<FnLogSet>(b"llama_log_set\0")
        .map_err(|e| e.to_string())?;
    log_set(Some(silent_log_cb), std::ptr::null_mut());

    let backend_load_all: FnVoid = *ggml
        .get::<FnVoid>(b"ggml_backend_load_all\0")
        .map_err(|e| e.to_string())?;
    backend_load_all();

    let backend_init: FnVoid = *llama
        .get::<FnVoid>(b"llama_backend_init\0")
        .map_err(|e| e.to_string())?;
    backend_init();

    macro_rules! sym {
        ($lib:expr, $name:literal, $ty:ty) => {
            *$lib
                .get::<$ty>(concat!($name, "\0").as_bytes())
                .map_err(|e| format!("缺少符号 {}: {e}", $name))?
        };
    }

    let api = LlamaApi {
        model_default_params: sym!(llama, "llama_model_default_params", FnModelDefaultParams),
        model_load_from_file: sym!(llama, "llama_model_load_from_file", FnModelLoad),
        model_free: sym!(llama, "llama_model_free", FnPtrVoid),
        model_get_vocab: sym!(llama, "llama_model_get_vocab", FnModelGetVocab),
        model_n_embd: sym!(llama, "llama_model_n_embd", FnModelNEmbd),
        context_default_params: sym!(llama, "llama_context_default_params", FnCtxDefaultParams),
        init_from_model: sym!(llama, "llama_init_from_model", FnInitFromModel),
        free: sym!(llama, "llama_free", FnPtrVoid),
        batch_init: sym!(llama, "llama_batch_init", FnBatchInit),
        batch_free: sym!(llama, "llama_batch_free", FnBatchFree),
        batch_get_one: sym!(llama, "llama_batch_get_one", FnBatchGetOne),
        decode: sym!(llama, "llama_decode", FnDecode),
        tokenize: sym!(llama, "llama_tokenize", FnTokenize),
        vocab_eos: sym!(llama, "llama_vocab_eos", FnVocabEos),
        token_to_piece: sym!(llama, "llama_token_to_piece", FnTokenToPiece),
        get_memory: sym!(llama, "llama_get_memory", FnGetMemory),
        memory_clear: sym!(llama, "llama_memory_clear", FnMemoryClear),
        sampler_chain_default_params: sym!(
            llama,
            "llama_sampler_chain_default_params",
            FnSamplerChainDefault
        ),
        sampler_chain_init: sym!(llama, "llama_sampler_chain_init", FnSamplerChainInit),
        sampler_chain_add: sym!(llama, "llama_sampler_chain_add", FnSamplerChainAdd),
        sampler_init_greedy: sym!(llama, "llama_sampler_init_greedy", FnSamplerInitGreedy),
        sampler_init_dist: sym!(llama, "llama_sampler_init_dist", FnSamplerInitDist),
        sampler_init_temp: sym!(llama, "llama_sampler_init_temp", FnSamplerInitTemp),
        sampler_init_top_k: sym!(llama, "llama_sampler_init_top_k", FnSamplerInitTopK),
        sampler_sample: sym!(llama, "llama_sampler_sample", FnSamplerSample),
        sampler_free: sym!(llama, "llama_sampler_free", FnPtrVoid),
        _ggml_base: ggml_base,
        _ggml: ggml,
        _llama: llama,
    };
    Ok(api)
}

pub struct LlamaModel {
    api: &'static LlamaApi,
    pub ptr: *mut c_void,
    pub vocab: *mut c_void,
    pub n_embd: usize,
    pub eos_token: LlamaToken,
}

unsafe impl Send for LlamaModel {}

impl LlamaModel {
    pub fn load(runtime_dir: &Path, model_path: &Path, use_gpu: bool) -> Result<Self, String> {
        let api = get_llama_api(runtime_dir)?;
        let path_str = model_path.to_string_lossy().replace('\\', "/");
        let c_path = CString::new(path_str).map_err(|_| "模型路径含非法字符".to_string())?;

        unsafe {
            let mut params = (api.model_default_params)();
            params.n_gpu_layers = if use_gpu { -1 } else { 0 };
            let mut null_dev: [*mut c_void; 1] = [std::ptr::null_mut()];
            if !use_gpu {
                params.devices = null_dev.as_mut_ptr();
            }
            let ptr = (api.model_load_from_file)(c_path.as_ptr(), params);
            if ptr.is_null() {
                return Err(format!("llama.cpp 加载模型失败: {}", model_path.display()));
            }
            let vocab = (api.model_get_vocab)(ptr);
            let n_embd = (api.model_n_embd)(ptr).max(0) as usize;
            let eos_token = (api.vocab_eos)(vocab);
            Ok(Self {
                api,
                ptr,
                vocab,
                n_embd,
                eos_token,
            })
        }
    }

    pub fn tokenize(&self, text: &str, add_special: bool, parse_special: bool) -> Vec<LlamaToken> {
        let bytes = text.as_bytes();
        let max_tokens = (bytes.len() + 32) as i32;
        let mut tokens = vec![0i32; max_tokens as usize];
        unsafe {
            let n = (self.api.tokenize)(
                self.vocab,
                bytes.as_ptr() as *const c_char,
                bytes.len() as i32,
                tokens.as_mut_ptr(),
                max_tokens,
                add_special,
                parse_special,
            );
            if n > 0 {
                tokens.truncate(n as usize);
                tokens
            } else {
                Vec::new()
            }
        }
    }

    pub fn token_to_id(&self, special: &str) -> LlamaToken {
        self.tokenize(special, false, true)
            .first()
            .copied()
            .unwrap_or(-1)
    }

    pub fn token_to_bytes(&self, token_id: LlamaToken) -> Vec<u8> {
        let mut buf = [0u8; 256];
        unsafe {
            let n = (self.api.token_to_piece)(
                self.vocab,
                token_id,
                buf.as_mut_ptr() as *mut c_char,
                buf.len() as i32,
                0,
                true,
            );
            if n > 0 {
                buf[..(n as usize).min(buf.len())].to_vec()
            } else {
                Vec::new()
            }
        }
    }

    pub fn api(&self) -> &'static LlamaApi {
        self.api
    }
}

impl Drop for LlamaModel {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                (self.api.model_free)(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct LlamaContext {
    api: &'static LlamaApi,
    pub ptr: *mut c_void,
}

unsafe impl Send for LlamaContext {}

impl LlamaContext {
    pub fn new(model: &LlamaModel, n_ctx: u32, n_batch: u32) -> Result<Self, String> {
        let api = model.api();
        unsafe {
            let mut params = (api.context_default_params)();
            params.n_ctx = n_ctx;
            params.n_batch = n_batch;
            params.n_ubatch = 512;
            params.n_seq_max = 1;
            params.embeddings = false;
            params.flash_attn_type = 1;
            params.offload_kqv = true;
            params.no_perf = true;

            let cpus = std::thread::available_parallelism()
                .map(|n| n.get() as i32)
                .unwrap_or(4);
            params.n_threads = (cpus / 2).max(1);
            params.n_threads_batch = cpus.max(1);

            let ptr = (api.init_from_model)(model.ptr, params);
            if ptr.is_null() {
                return Err("llama_init_from_model 失败".into());
            }
            Ok(Self { api, ptr })
        }
    }

    pub fn clear_kv_cache(&self) {
        unsafe {
            let mem = (self.api.get_memory)(self.ptr);
            if !mem.is_null() {
                (self.api.memory_clear)(mem, true);
            }
        }
    }

    /// Prefill a sequence of embeddings `[n_tokens, n_embd]` with explicit position array
    /// (supports Qwen3 4-plane positions of length `n_tokens * 4`).
    pub fn decode_embeddings(
        &self,
        embd: &[f32],
        n_tokens: usize,
        n_embd: usize,
        pos_data: &[LlamaPos],
    ) -> Result<(), String> {
        unsafe {
            let cap = (n_tokens * 4).max(8192) as i32;
            let mut batch = (self.api.batch_init)(cap, n_embd as i32, 1);
            std::ptr::copy_nonoverlapping(embd.as_ptr(), batch.embd, n_tokens * n_embd);
            std::ptr::copy_nonoverlapping(pos_data.as_ptr(), batch.pos, pos_data.len());
            batch.n_tokens = n_tokens as i32;
            for i in 0..n_tokens {
                *batch.n_seq_id.add(i) = 1;
                *(*batch.seq_id.add(i)) = 0;
                *batch.logits.add(i) = if i + 1 == n_tokens { 1 } else { 0 };
            }
            let rc = (self.api.decode)(self.ptr, batch);
            (self.api.batch_free)(batch);
            if rc != 0 {
                return Err(format!("llama_decode prefill 返回错误码 {rc}"));
            }
        }
        Ok(())
    }

    pub fn decode_single_token(&self, mut token: LlamaToken) -> i32 {
        unsafe {
            let batch = (self.api.batch_get_one)(&mut token as *mut LlamaToken, 1);
            (self.api.decode)(self.ptr, batch)
        }
    }
}

impl Drop for LlamaContext {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                (self.api.free)(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct LlamaSampler {
    api: &'static LlamaApi,
    pub ptr: *mut c_void,
}

impl LlamaSampler {
    pub fn new(api: &'static LlamaApi, temperature: f32, seed: u32) -> Self {
        unsafe {
            let sparams = (api.sampler_chain_default_params)();
            let ptr = (api.sampler_chain_init)(sparams);
            if temperature > 0.0 {
                (api.sampler_chain_add)(ptr, (api.sampler_init_top_k)(50));
                (api.sampler_chain_add)(ptr, (api.sampler_init_temp)(temperature));
                (api.sampler_chain_add)(ptr, (api.sampler_init_dist)(seed));
            } else {
                (api.sampler_chain_add)(ptr, (api.sampler_init_greedy)());
            }
            Self { api, ptr }
        }
    }

    pub fn sample(&self, ctx: &LlamaContext) -> LlamaToken {
        unsafe { (self.api.sampler_sample)(self.ptr, ctx.ptr, -1) }
    }
}

impl Drop for LlamaSampler {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                (self.api.sampler_free)(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}
