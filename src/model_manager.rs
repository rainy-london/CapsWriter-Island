//! Built-in ASR model catalog, WinHTTP multi-mirror streaming downloader (auto-proxy),
//! ZIP extractor, local folder importer, safe disk deletion, and async ASR worker thread.

use crate::asr::{find_file_in_dir, load_engine_for_model, AsrEngine, AsrResult};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_INTERNET_SCHEME,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone)]
pub struct ArchivePart {
    pub archive_name: &'static str,
    pub target_subdir: &'static str,
    pub required_files: &'static [&'static str],
}

#[derive(Debug, Clone)]
pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub tag: &'static str,
    pub approx_mb: u32,
    pub archives: &'static [ArchivePart],
    pub engine_ready: bool,
}

pub const MODEL_CATALOG: &[ModelSpec] = &[
    ModelSpec {
        id: "qwen3-asr-1.7b-q5",
        name: "Qwen3-ASR 1.7B (Q5_K)",
        tag: "GPU 旗舰 · 精度最高",
        approx_mb: 1861,
        archives: &[ArchivePart {
            archive_name: "Qwen3-ASR-1.7B-q5_k.zip",
            target_subdir: "",
            required_files: &[
                "qwen3_asr_encoder_frontend.onnx",
                "qwen3_asr_encoder_backend.onnx",
                "qwen3_asr_llm.gguf",
            ],
        }],
        engine_ready: true,
    },
    ModelSpec {
        id: "qwen3-asr-1.7b-q4",
        name: "Qwen3-ASR 1.7B (Q4_K)",
        tag: "GPU 推荐 · 省显存",
        approx_mb: 1345,
        archives: &[ArchivePart {
            archive_name: "Qwen3-ASR-1.7B-q4_k.zip",
            target_subdir: "",
            required_files: &[
                "qwen3_asr_encoder_frontend.onnx",
                "qwen3_asr_encoder_backend.onnx",
                "qwen3_asr_llm.gguf",
            ],
        }],
        engine_ready: true,
    },
    ModelSpec {
        id: "sensevoice-small",
        name: "SenseVoice-Small",
        tag: "CPU / GPU 极速轻量",
        approx_mb: 414,
        archives: &[ArchivePart {
            archive_name: "Sensevoice-Small-ONNX.zip",
            target_subdir: "",
            required_files: &[
                "SenseVoice-Encoder.fp16.onnx",
                "SenseVoice-CTC.fp16.onnx",
                "tokenizer.bpe.model",
            ],
        }],
        engine_ready: true,
    },
    ModelSpec {
        id: "fun-asr-nano",
        name: "Fun-ASR-Nano",
        tag: "GPU 均衡 · 高准确率",
        approx_mb: 796,
        archives: &[ArchivePart {
            archive_name: "Fun-ASR-Nano-GGUF.zip",
            target_subdir: "",
            required_files: &[
                "Fun-ASR-Nano-Encoder-Adaptor.fp16.onnx",
                "Fun-ASR-Nano-Decoder.q5_k.gguf",
            ],
        }],
        engine_ready: true,
    },
    ModelSpec {
        id: "paraformer",
        name: "Paraformer + 标点",
        tag: "纯 CPU 零显存 · 自带标点",
        approx_mb: 488,
        archives: &[
            ArchivePart {
                archive_name: "Paraformer.zip",
                target_subdir: "asr",
                required_files: &["model.onnx", "tokens.txt"],
            },
            ArchivePart {
                archive_name: "Punct-CT-Transformer.zip",
                target_subdir: "punct",
                required_files: &["model.onnx"],
            },
        ],
        engine_ready: true,
    },
];

pub fn find_spec(model_id: &str) -> Option<&'static ModelSpec> {
    MODEL_CATALOG.iter().find(|m| m.id == model_id)
}

#[derive(Debug, Clone)]
pub struct ModelRowState {
    pub id: String,
    pub name: String,
    pub tag: String,
    pub approx_mb: u32,
    pub engine_ready: bool,
    pub installed: bool,
    pub disk_bytes: u64,
    pub is_active: bool,
    pub is_loading: bool,
    pub download_progress: Option<f32>, // 0.0..=1.0
    pub download_label: String,
}

#[derive(Debug, Clone)]
pub enum ModelEvent {
    Loading { model_id: String, name: String },
    Loaded { model_id: String, name: String },
    LoadFailed {
        #[allow(dead_code)]
        model_id: String,
        error: String,
    },
    Unloaded,
    Transcribed(AsrResult),
    TranscribeError(String),
    DownloadProgress {
        model_id: String,
        progress: f32,
        label: String,
    },
    DownloadFinished {
        model_id: String,
        ok: bool,
        message: String,
    },
    Deleted {
        #[allow(dead_code)]
        model_id: String,
        ok: bool,
        message: String,
    },
}

pub fn model_dir_for(models_root: &Path, model_id: &str) -> PathBuf {
    models_root.join(model_id)
}

pub fn is_model_installed(models_root: &Path, spec: &ModelSpec) -> bool {
    let dir = model_dir_for(models_root, spec.id);
    if !dir.is_dir() {
        return false;
    }
    if spec.id == "paraformer" {
        let asr_sub = dir.join("asr");
        let has_asr = if asr_sub.is_dir() {
            find_file_in_dir(&asr_sub, "model.onnx").is_some()
                && find_file_in_dir(&asr_sub, "tokens.txt").is_some()
        } else {
            find_file_in_dir(&dir, "model.onnx").is_some()
                && find_file_in_dir(&dir, "tokens.txt").is_some()
        };
        return has_asr;
    }
    spec.archives.iter().all(|part| {
        let base = if part.target_subdir.is_empty() {
            dir.clone()
        } else {
            dir.join(part.target_subdir)
        };
        base.is_dir()
            && part
                .required_files
                .iter()
                .all(|f| find_file_in_dir(&base, f).is_some())
    })
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut sum = 0u64;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            sum += dir_size_bytes(&p);
        } else if let Ok(meta) = ent.metadata() {
            sum += meta.len();
        }
    }
    sum
}

pub fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.0} MB", b / MB)
    } else if bytes > 0 {
        format!("{} KB", bytes / 1024)
    } else {
        "0 MB".to_string()
    }
}

pub fn mirror_display_name(mirror: &str) -> &'static str {
    match mirror {
        "github" => "GitHub 直连",
        "backup" | "huggingface" => "备用加速镜像",
        _ => "国内加速镜像",
    }
}

pub fn next_mirror(mirror: &str) -> &'static str {
    match mirror {
        "mirror" => "github",
        "github" => "backup",
        _ => "mirror",
    }
}

pub fn download_urls_for_archive(archive_name: &str, mirror: &str) -> Vec<String> {
    let gh = format!(
        "https://github.com/HaujetZhao/CapsWriter-Offline/releases/download/models/{archive_name}"
    );
    let gh_proxy_1 = format!("https://ghfast.top/{gh}");
    let gh_proxy_2 = format!("https://gh-proxy.org/{gh}");

    match mirror {
        "github" => vec![gh],
        "backup" | "huggingface" => vec![gh_proxy_2, gh],
        _ => vec![gh_proxy_1, gh_proxy_2, gh],
    }
}

fn link_or_copy(src: &Path, dst: &Path) -> Result<bool, String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    if fs::hard_link(src, dst).is_ok() {
        Ok(true)
    } else {
        fs::copy(src, dst).map_err(|e| format!("复制模型文件失败: {e}"))?;
        Ok(false)
    }
}

/// Import an existing local folder containing required files for `model_id` into `models_root/<id>`.
/// Uses instant NTFS hard links when on the same volume, falling back to file copy across volumes.
pub fn import_local_model(
    models_root: &Path,
    model_id: &str,
    src_dir: &Path,
) -> Result<String, String> {
    let spec = find_spec(model_id).ok_or_else(|| format!("未知模型 {model_id}"))?;
    let dst_dir = model_dir_for(models_root, model_id);
    let mut linked = 0usize;
    let mut copied = 0usize;

    if model_id == "paraformer" {
        let tok_path = find_file_in_dir(src_dir, "tokens.txt")
            .ok_or_else(|| "所选目录缺少必需文件：tokens.txt".to_string())?;
        let asr_model_path = tok_path
            .parent()
            .map(|p| p.join("model.onnx"))
            .filter(|p| p.is_file())
            .or_else(|| find_file_in_dir(src_dir, "model.onnx"))
            .ok_or_else(|| "所选目录缺少必需文件：model.onnx".to_string())?;

        let asr_dst = dst_dir.join("asr");
        if link_or_copy(&asr_model_path, &asr_dst.join("model.onnx"))? {
            linked += 1;
        } else {
            copied += 1;
        }
        if link_or_copy(&tok_path, &asr_dst.join("tokens.txt"))? {
            linked += 1;
        } else {
            copied += 1;
        }

        // Optional: also auto-import sibling Punct-CT-Transformer if present under src_dir
        if let Some(punc_src) = find_punct_onnx_in_dir(src_dir, &asr_model_path) {
            let punc_dst = dst_dir.join("punct");
            if link_or_copy(&punc_src, &punc_dst.join("model.onnx"))? {
                linked += 1;
            } else {
                copied += 1;
            }
        }
    } else {
        let mut found_files: Vec<(&str, &str, PathBuf)> = Vec::new();
        for part in spec.archives {
            for &req in part.required_files {
                let Some(p) = find_file_in_dir(src_dir, req) else {
                    return Err(format!("所选目录缺少必需文件：{req}"));
                };
                found_files.push((part.target_subdir, req, p));
            }
        }

        fs::create_dir_all(&dst_dir).map_err(|e| format!("创建模型目录失败: {e}"))?;
        for (subdir, name, src_path) in found_files {
            let dst_path = if subdir.is_empty() {
                dst_dir.join(name)
            } else {
                dst_dir.join(subdir).join(name)
            };
            if link_or_copy(&src_path, &dst_path)? {
                linked += 1;
            } else {
                copied += 1;
            }
        }
    }

    if linked > 0 && copied == 0 {
        Ok(format!("已秒速导入 {}", spec.name))
    } else {
        Ok(format!("已导入 {}", spec.name))
    }
}

fn find_punct_onnx_in_dir(root: &Path, exclude: &Path) -> Option<PathBuf> {
    fn walk(dir: &Path, exclude: &Path, depth: usize) -> Option<PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        for ent in entries.flatten() {
            let p = ent.path();
            if p.is_file()
                && p.file_name().and_then(|n| n.to_str()) == Some("model.onnx")
                && p != exclude
            {
                let path_low = p.to_string_lossy().to_ascii_lowercase();
                if path_low.contains("punct") || path_low.contains("ct-transformer") {
                    return Some(p);
                }
            } else if p.is_dir() && depth > 0 {
                if let Some(found) = walk(&p, exclude, depth - 1) {
                    return Some(found);
                }
            }
        }
        None
    }
    walk(root, exclude, 3)
}

/// Start streaming download + extraction of `model_id` (supports single or multi-archive specs).
/// Returns a cancel flag that aborts the download immediately when set to `true`.
pub fn spawn_model_download<F>(
    models_root: PathBuf,
    model_id: String,
    mirror: String,
    on_event: F,
) -> Arc<AtomicBool>
where
    F: Fn(ModelEvent) + Send + Sync + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);

    thread::Builder::new()
        .name(format!("dl-{model_id}"))
        .spawn(move || {
            let Some(spec) = find_spec(&model_id) else {
                on_event(ModelEvent::DownloadFinished {
                    model_id,
                    ok: false,
                    message: "未知模型".into(),
                });
                return;
            };

            let dl_dir = models_root.join(".downloads");
            let _ = fs::create_dir_all(&dl_dir);
            let final_dir = model_dir_for(&models_root, spec.id);
            let staging_dir = models_root.join(format!(".staging_{}", spec.id));
            let _ = fs::remove_dir_all(&staging_dir);
            if let Err(e) = fs::create_dir_all(&staging_dir) {
                on_event(ModelEvent::DownloadFinished {
                    model_id,
                    ok: false,
                    message: format!("创建暂存目录失败: {e}"),
                });
                return;
            }

            let total_parts = spec.archives.len().max(1);

            for (part_idx, part) in spec.archives.iter().enumerate() {
                if cancel_bg.load(Ordering::Relaxed) {
                    let _ = fs::remove_dir_all(&staging_dir);
                    on_event(ModelEvent::DownloadFinished {
                        model_id,
                        ok: false,
                        message: "已取消下载".into(),
                    });
                    return;
                }

                let part_path = dl_dir.join(format!("{}_part{}.zip.part", spec.id, part_idx));
                let _ = fs::remove_file(&part_path);
                let urls = download_urls_for_archive(part.archive_name, &mirror);
                let mut last_err = "下载失败".to_string();
                let mut downloaded_ok = false;

                let part_base = part_idx as f32 / total_parts as f32;
                let part_span = 1.0 / total_parts as f32;
                let prefix = if total_parts > 1 {
                    format!("[{}/{}] ", part_idx + 1, total_parts)
                } else {
                    String::new()
                };

                for url in urls {
                    if cancel_bg.load(Ordering::Relaxed) {
                        last_err = "已取消下载".into();
                        break;
                    }
                    let _ = fs::remove_file(&part_path);
                    let res = winhttp_download_file(
                        &url,
                        &part_path,
                        &cancel_bg,
                        |done, total, speed_bps| {
                            let local_prog = if total > 0 {
                                (done as f32 / total as f32).clamp(0.0, 0.98)
                            } else {
                                0.0
                            };
                            let overall_prog =
                                (part_base + local_prog * part_span * 0.95).clamp(0.0, 0.99);
                            let speed_mb = speed_bps / (1024.0 * 1024.0);
                            let label = if total > 0 {
                                format!("{prefix}{:.0}% · {:.1} MB/s", local_prog * 100.0, speed_mb)
                            } else {
                                format!("{prefix}{} · {:.1} MB/s", format_bytes(done), speed_mb)
                            };
                            on_event(ModelEvent::DownloadProgress {
                                model_id: model_id.clone(),
                                progress: overall_prog,
                                label,
                            });
                        },
                    );
                    match res {
                        Ok(()) => {
                            downloaded_ok = true;
                            break;
                        }
                        Err(e) => {
                            last_err = e;
                            if cancel_bg.load(Ordering::Relaxed) {
                                break;
                            }
                        }
                    }
                }

                if !downloaded_ok {
                    let _ = fs::remove_file(&part_path);
                    let _ = fs::remove_dir_all(&staging_dir);
                    on_event(ModelEvent::DownloadFinished {
                        model_id,
                        ok: false,
                        message: last_err,
                    });
                    return;
                }

                on_event(ModelEvent::DownloadProgress {
                    model_id: model_id.clone(),
                    progress: (part_base + part_span * 0.96).clamp(0.0, 0.99),
                    label: format!("{prefix}正在解压..."),
                });

                let target_dir = if part.target_subdir.is_empty() {
                    staging_dir.clone()
                } else {
                    staging_dir.join(part.target_subdir)
                };
                let extract_res =
                    extract_archive_part(&part_path, &models_root, &target_dir, part, spec.id);
                let _ = fs::remove_file(&part_path);
                if let Err(e) = extract_res {
                    let _ = fs::remove_dir_all(&staging_dir);
                    on_event(ModelEvent::DownloadFinished {
                        model_id,
                        ok: false,
                        message: e,
                    });
                    return;
                }
            }

            let _ = fs::remove_dir_all(&final_dir);
            if let Err(e) = fs::rename(&staging_dir, &final_dir) {
                let _ = fs::remove_dir_all(&staging_dir);
                on_event(ModelEvent::DownloadFinished {
                    model_id,
                    ok: false,
                    message: format!("提交模型目录失败: {e}"),
                });
                return;
            }

            on_event(ModelEvent::DownloadFinished {
                model_id,
                ok: true,
                message: format!("{} 下载完成", spec.name),
            });
        })
        .ok();

    cancel
}

fn extract_archive_part(
    zip_path: &Path,
    models_root: &Path,
    target_dir: &Path,
    part: &ArchivePart,
    spec_id: &str,
) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("打开压缩包失败: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("压缩包损坏或格式无效: {e}"))?;

    let tmp_dir = models_root.join(format!(".extract_{spec_id}"));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("创建临时解压目录失败: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("读取压缩条目失败: {e}"))?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = tmp_dir.join(rel_path);
        if entry.is_dir() {
            let _ = fs::create_dir_all(&out_path);
        } else {
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut out_f =
                File::create(&out_path).map_err(|e| format!("解压写入文件失败: {e}"))?;
            io::copy(&mut entry, &mut out_f).map_err(|e| format!("解压流复制失败: {e}"))?;
        }
    }

    fs::create_dir_all(target_dir).map_err(|e| format!("创建目标模型目录失败: {e}"))?;
    for &req in part.required_files {
        let Some(src) = find_file_in_dir(&tmp_dir, req) else {
            let _ = fs::remove_dir_all(&tmp_dir);
            return Err(format!("压缩包内缺少必需文件：{req}"));
        };
        let dst = target_dir.join(req);
        if fs::rename(&src, &dst).is_err() {
            fs::copy(&src, &dst).map_err(|e| format!("移动文件 {req} 失败: {e}"))?;
        }
    }
    let _ = fs::remove_dir_all(&tmp_dir);
    Ok(())
}

/// Native WinHTTP HTTPS streaming downloader with automatic Windows system proxy support.
fn winhttp_download_file<F>(
    url: &str,
    dst_path: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u64, u64, f64),
{
    unsafe {
        let url_h = HSTRING::from(url);
        let mut host_buf = [0u16; 256];
        let mut path_buf = [0u16; 2048];
        let mut comps = URL_COMPONENTS {
            dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
            lpszHostName: windows::core::PWSTR(host_buf.as_mut_ptr()),
            dwHostNameLength: host_buf.len() as u32,
            lpszUrlPath: windows::core::PWSTR(path_buf.as_mut_ptr()),
            dwUrlPathLength: path_buf.len() as u32,
            ..Default::default()
        };

        let url_slice = url_h.as_wide();
        WinHttpCrackUrl(url_slice, 0, &mut comps)
            .map_err(|e| format!("解析下载链接失败: {e}"))?;

        let host_len = comps.dwHostNameLength as usize;
        let path_len = comps.dwUrlPathLength as usize;
        let host_h = HSTRING::from_wide(&host_buf[..host_len]).unwrap_or_default();
        let path_h = HSTRING::from_wide(&path_buf[..path_len]).unwrap_or_default();
        let is_https = comps.nScheme == WINHTTP_INTERNET_SCHEME(2); // INTERNET_SCHEME_HTTPS

        let session = WinHttpOpen(
            w!("CapsWriter-Island/1.0"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("初始化 WinHTTP 失败".into());
        }

        let _ = WinHttpSetTimeouts(session, 15_000, 15_000, 30_000, 60_000);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(session),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_le_bytes()),
        );

        let connect = WinHttpConnect(session, PCWSTR(host_h.as_ptr()), comps.nPort, 0);
        if connect.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err("连接下载服务器失败".into());
        }

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            Default::default()
        };
        let req = WinHttpOpenRequest(
            connect,
            w!("GET"),
            PCWSTR(path_h.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(connect);
            let _ = WinHttpCloseHandle(session);
            return Err("创建 HTTP 请求失败".into());
        }

        let result = (|| -> Result<(), String> {
            WinHttpSendRequest(req, None, None, 0, 0, 0)
                .map_err(|e| format!("发送下载请求失败: {e}"))?;
            WinHttpReceiveResponse(req, std::ptr::null_mut())
                .map_err(|e| format!("接收服务器响应失败: {e}"))?;

            let mut status_code = 0u32;
            let mut sc_len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut u32 as *mut _),
                &mut sc_len,
                std::ptr::null_mut(),
            )
            .map_err(|e| format!("读取 HTTP 状态码失败: {e}"))?;

            if !(200..300).contains(&status_code) {
                return Err(format!("服务器返回 HTTP {status_code}"));
            }

            let mut content_len_str = [0u16; 64];
            let mut cl_bytes = (content_len_str.len() * 2) as u32;
            let total_bytes: u64 = if WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_CONTENT_LENGTH,
                PCWSTR::null(),
                Some(content_len_str.as_mut_ptr() as *mut _),
                &mut cl_bytes,
                std::ptr::null_mut(),
            )
            .is_ok()
            {
                let chars = (cl_bytes as usize) / 2;
                String::from_utf16_lossy(&content_len_str[..chars])
                    .trim_matches('\0')
                    .trim()
                    .parse()
                    .unwrap_or(0)
            } else {
                0
            };

            let mut file = File::create(dst_path).map_err(|e| format!("创建临时文件失败: {e}"))?;
            let mut buf = vec![0u8; 64 * 1024];
            let mut downloaded = 0u64;
            let t_start = Instant::now();
            let mut last_report = Instant::now();

            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("已取消下载".into());
                }
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(req, &mut avail)
                    .map_err(|e| format!("下载流中断: {e}"))?;
                if avail == 0 {
                    break;
                }
                let to_read = (avail as usize).min(buf.len()) as u32;
                let mut read = 0u32;
                WinHttpReadData(req, buf.as_mut_ptr() as *mut _, to_read, &mut read)
                    .map_err(|e| format!("读取下载数据失败: {e}"))?;
                if read == 0 {
                    break;
                }
                file.write_all(&buf[..read as usize])
                    .map_err(|e| format!("写入磁盘失败: {e}"))?;
                downloaded += read as u64;

                if last_report.elapsed() >= Duration::from_millis(120) {
                    let secs = t_start.elapsed().as_secs_f64().max(0.05);
                    on_progress(downloaded, total_bytes, downloaded as f64 / secs);
                    last_report = Instant::now();
                }
            }
            file.flush().map_err(|e| format!("落盘失败: {e}"))?;
            let secs = t_start.elapsed().as_secs_f64().max(0.05);
            on_progress(downloaded, total_bytes, downloaded as f64 / secs);
            Ok(())
        })();

        let _ = WinHttpCloseHandle(req);
        let _ = WinHttpCloseHandle(connect);
        let _ = WinHttpCloseHandle(session);
        result
    }
}

// =========================================================================
// Async ASR Engine Worker Thread (single owner of GPU VRAM & model handles)
// =========================================================================

enum WorkerCmd {
    Load {
        model_id: String,
        model_dir: PathBuf,
        runtime_dir: PathBuf,
        use_gpu: bool,
    },
    Unload,
    Delete {
        model_id: String,
        models_root: PathBuf,
    },
    Transcribe {
        audio_16k: Vec<f32>,
        language: String,
        context: String,
    },
    Shutdown,
}

pub struct AsrWorker {
    tx: Sender<WorkerCmd>,
    handle: Option<JoinHandle<()>>,
}

impl AsrWorker {
    pub fn start<F>(on_event: F) -> Self
    where
        F: Fn(ModelEvent) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel::<WorkerCmd>();
        let handle = thread::Builder::new()
            .name("asr-engine-worker".into())
            .spawn(move || {
                let mut engine: Option<Box<dyn AsrEngine>> = None;

                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        WorkerCmd::Load {
                            model_id,
                            model_dir,
                            runtime_dir,
                            use_gpu,
                        } => {
                            let name = find_spec(&model_id)
                                .map(|s| s.name.to_string())
                                .unwrap_or_else(|| model_id.clone());
                            on_event(ModelEvent::Loading {
                                model_id: model_id.clone(),
                                name: name.clone(),
                            });
                            // Explicitly unload prior model first to release VRAM & file locks
                            engine = None;
                            match load_engine_for_model(&model_id, &model_dir, &runtime_dir, use_gpu)
                            {
                                Ok(eng) => {
                                    engine = Some(eng);
                                    on_event(ModelEvent::Loaded { model_id, name });
                                }
                                Err(error) => {
                                    on_event(ModelEvent::LoadFailed { model_id, error });
                                }
                            }
                        }
                        WorkerCmd::Unload => {
                            engine = None;
                            on_event(ModelEvent::Unloaded);
                        }
                        WorkerCmd::Delete {
                            model_id,
                            models_root,
                        } => {
                            let was_loaded = engine
                                .as_ref()
                                .map(|e| e.model_id() == model_id)
                                .unwrap_or(false);
                            if was_loaded {
                                engine = None;
                                on_event(ModelEvent::Unloaded);
                            }
                            let dir = model_dir_for(&models_root, &model_id);
                            let res = if dir.exists() {
                                fs::remove_dir_all(&dir)
                            } else {
                                Ok(())
                            };
                            match res {
                                Ok(()) => {
                                    let msg = format!(
                                        "已删除 {}",
                                        find_spec(&model_id)
                                            .map(|s| s.name)
                                            .unwrap_or(&model_id)
                                    );
                                    on_event(ModelEvent::Deleted {
                                        model_id,
                                        ok: true,
                                        message: msg,
                                    });
                                }
                                Err(e) => on_event(ModelEvent::Deleted {
                                    model_id,
                                    ok: false,
                                    message: format!("删除失败: {e}"),
                                }),
                            }
                        }
                        WorkerCmd::Transcribe {
                            audio_16k,
                            language,
                            context,
                        } => match engine.as_mut() {
                            Some(eng) => match eng.transcribe(&audio_16k, &language, &context) {
                                Ok(res) => on_event(ModelEvent::Transcribed(res)),
                                Err(e) => on_event(ModelEvent::TranscribeError(e)),
                            },
                            None => on_event(ModelEvent::TranscribeError(
                                "请先在右键「模型管理」中下载或导入模型".into(),
                            )),
                        },
                        WorkerCmd::Shutdown => {
                            drop(engine.take());
                            break;
                        }
                    }
                }
            })
            .ok();

        Self { tx, handle }
    }

    pub fn load_model(
        &self,
        model_id: String,
        model_dir: PathBuf,
        runtime_dir: PathBuf,
        use_gpu: bool,
    ) {
        let _ = self.tx.send(WorkerCmd::Load {
            model_id,
            model_dir,
            runtime_dir,
            use_gpu,
        });
    }

    pub fn unload_model(&self) {
        let _ = self.tx.send(WorkerCmd::Unload);
    }

    pub fn delete_model(&self, model_id: String, models_root: PathBuf) {
        let _ = self.tx.send(WorkerCmd::Delete {
            model_id,
            models_root,
        });
    }

    pub fn transcribe(&self, audio_16k: Vec<f32>, language: String, context: String) {
        let _ = self.tx.send(WorkerCmd::Transcribe {
            audio_16k,
            language,
            context,
        });
    }

    pub fn stop(&mut self) {
        let _ = self.tx.send(WorkerCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AsrWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_and_delete_model_lifecycle() {
        let root = std::env::temp_dir().join(format!("cw_mm_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src_sv");
        let models = root.join("models");
        fs::create_dir_all(&src).unwrap();
        for f in [
            "SenseVoice-Encoder.fp16.onnx",
            "SenseVoice-CTC.fp16.onnx",
            "tokenizer.bpe.model",
        ] {
            fs::write(src.join(f), b"dummy-model-data").unwrap();
        }

        let spec = find_spec("sensevoice-small").unwrap();
        assert!(!is_model_installed(&models, spec));

        let msg = import_local_model(&models, "sensevoice-small", &src).unwrap();
        assert!(msg.contains("SenseVoice"));
        assert!(is_model_installed(&models, spec));
        assert!(dir_size_bytes(&model_dir_for(&models, "sensevoice-small")) > 0);

        fs::remove_dir_all(model_dir_for(&models, "sensevoice-small")).unwrap();
        assert!(!is_model_installed(&models, spec));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "downloads SenseVoice-Small over network and runs live ONNX inference"]
    fn live_winhttp_download_and_sensevoice_e2e() {
        let root = PathBuf::from(
            std::env::var("CW_TEST_SV_ROOT").expect("set CW_TEST_SV_ROOT"),
        );
        let runtime_dir = PathBuf::from(
            std::env::var("CW_TEST_RUNTIME_DIR").expect("set CW_TEST_RUNTIME_DIR"),
        );
        let wav_path = PathBuf::from(
            std::env::var("CW_TEST_WAV").expect("set CW_TEST_WAV"),
        );
        let mirror = std::env::var("CW_TEST_MIRROR").unwrap_or_else(|_| "github".into());

        let models_dir = root.join("models");
        let spec = find_spec("sensevoice-small").unwrap();
        if !is_model_installed(&models_dir, spec) {
            let (tx, rx) = mpsc::channel();
            let _cancel = spawn_model_download(
                models_dir.clone(),
                "sensevoice-small".into(),
                mirror,
                move |ev| {
                    let _ = tx.send(ev);
                },
            );
            let mut finished_ok = false;
            let mut last_pct = -1i32;
            while let Ok(ev) = rx.recv() {
                match ev {
                    ModelEvent::DownloadProgress {
                        progress, label, ..
                    } => {
                        let pct = (progress * 100.0) as i32;
                        if pct >= last_pct + 10 || label.contains("解压") {
                            eprintln!("[SV-DL] {label}");
                            last_pct = pct;
                        }
                    }
                    ModelEvent::DownloadFinished { ok, message, .. } => {
                        eprintln!("[SV-DL] FINISHED ok={ok} msg={message}");
                        finished_ok = ok;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(finished_ok, "SenseVoice download/extract failed");
        }
        assert!(is_model_installed(&models_dir, spec));

        // Load 16kHz mono PCM16 WAV
        let wav_bytes = fs::read(&wav_path).unwrap();
        let mut pos = 12usize;
        let mut samples = Vec::new();
        while pos + 8 <= wav_bytes.len() {
            let id = &wav_bytes[pos..pos + 4];
            let sz = u32::from_le_bytes(wav_bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if id == b"data" {
                for chunk in wav_bytes[pos + 8..(pos + 8 + sz).min(wav_bytes.len())].chunks_exact(2)
                {
                    let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                    samples.push(v as f32 / 32768.0);
                }
                break;
            }
            pos += 8 + sz;
        }
        assert!(samples.len() > 16000);

        let t0 = Instant::now();
        let mut eng = load_engine_for_model(
            "sensevoice-small",
            &model_dir_for(&models_dir, "sensevoice-small"),
            &runtime_dir,
            true,
        )
        .expect("load SenseVoiceEngine");
        eprintln!(
            "[SV-E2E] Loaded SenseVoice-Small in {:.2}s",
            t0.elapsed().as_secs_f32()
        );
        let res = eng.transcribe(&samples, "auto", "").expect("transcribe");
        eprintln!(
            "[SV-E2E] Result ({:.3}s): {}",
            res.latency_sec, res.text
        );
        assert!(
            res.text.contains("同步会") || res.text.contains("语音识别"),
            "unexpected text: {}",
            res.text
        );
    }

    #[test]
    #[ignore = "full matrix: download, cancel, hot-switch, transcribe, and active-delete all 5 catalog models"]
    fn live_all_five_models_full_lifecycle_e2e() {
        let root = PathBuf::from(
            std::env::var("CW_TEST_MATRIX_ROOT").expect("set CW_TEST_MATRIX_ROOT"),
        );
        let runtime_dir = PathBuf::from(
            std::env::var("CW_TEST_RUNTIME_DIR").expect("set CW_TEST_RUNTIME_DIR"),
        );
        let wav_path = PathBuf::from(
            std::env::var("CW_TEST_WAV").expect("set CW_TEST_WAV"),
        );
        let mirror = std::env::var("CW_TEST_MIRROR").unwrap_or_else(|_| "mirror".into());

        let _ = fs::remove_dir_all(&root);
        let models_dir = root.join("models");
        fs::create_dir_all(&models_dir).unwrap();

        // Load 16kHz mono PCM16 WAV
        let wav_bytes = fs::read(&wav_path).unwrap();
        let mut pos = 12usize;
        let mut samples = Vec::new();
        while pos + 8 <= wav_bytes.len() {
            let id = &wav_bytes[pos..pos + 4];
            let sz = u32::from_le_bytes(wav_bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
            if id == b"data" {
                for chunk in wav_bytes[pos + 8..(pos + 8 + sz).min(wav_bytes.len())].chunks_exact(2)
                {
                    let v = i16::from_le_bytes([chunk[0], chunk[1]]);
                    samples.push(v as f32 / 32768.0);
                }
                break;
            }
            pos += 8 + sz;
        }
        assert!(samples.len() > 16000);

        // 0. Test mid-stream download cancellation & cleanup
        {
            let (tx, rx) = mpsc::channel();
            let cancel = spawn_model_download(
                models_dir.clone(),
                "sensevoice-small".into(),
                mirror.clone(),
                move |ev| {
                    let _ = tx.send(ev);
                },
            );
            let mut cancelled_cleanly = false;
            while let Ok(ev) = rx.recv() {
                match ev {
                    ModelEvent::DownloadProgress { .. } => {
                        cancel.store(true, Ordering::SeqCst);
                    }
                    ModelEvent::DownloadFinished { ok, message, .. } => {
                        eprintln!("[CANCEL-TEST] ok={ok} msg={message}");
                        cancelled_cleanly = !ok && message.contains("取消");
                        break;
                    }
                    _ => {}
                }
            }
            assert!(cancelled_cleanly, "download cancel did not abort cleanly");
            assert!(!is_model_installed(
                &models_dir,
                find_spec("sensevoice-small").unwrap()
            ));
        }

        // 1. Start single-owner production AsrWorker
        let (w_tx, w_rx) = mpsc::channel::<ModelEvent>();
        let mut worker = AsrWorker::start(move |ev| {
            let _ = w_tx.send(ev);
        });

        // Test all 5 catalog entries in order (tests multi-archive Paraformer, pure ONNX SenseVoice,
        // GGUF Fun-ASR-Nano, Qwen3-Q4_K, and Qwen3-Q5_K + real VRAM hot-switch + Windows active file unlock/delete)
        let order = [
            "paraformer",
            "sensevoice-small",
            "fun-asr-nano",
            "qwen3-asr-1.7b-q4",
            "qwen3-asr-1.7b-q5",
        ];

        let mut prev_id: Option<&str> = None;

        for &id in &order {
            let spec = find_spec(id).unwrap();
            eprintln!("\n========== [{id}] {} ==========", spec.name);

            // Download via WinHTTP
            let t_dl = Instant::now();
            let (d_tx, d_rx) = mpsc::channel();
            let _cancel = spawn_model_download(
                models_dir.clone(),
                id.to_string(),
                mirror.clone(),
                move |ev| {
                    let _ = d_tx.send(ev);
                },
            );
            let mut dl_ok = false;
            let mut dl_msg = String::new();
            let mut last_bucket = -1i32;
            while let Ok(ev) = d_rx.recv() {
                match ev {
                    ModelEvent::DownloadProgress {
                        progress, label, ..
                    } => {
                        let b = (progress * 4.0) as i32; // report ~25/50/75% + extract
                        if b > last_bucket || label.contains("解压") {
                            eprintln!("  [DL] {label}");
                            last_bucket = b;
                        }
                    }
                    ModelEvent::DownloadFinished { ok, message, .. } => {
                        dl_ok = ok;
                        dl_msg = message;
                        break;
                    }
                    _ => {}
                }
            }
            assert!(dl_ok, "[{id}] download failed: {dl_msg}");
            assert!(is_model_installed(&models_dir, spec), "[{id}] not installed after extract");
            let sz = format_bytes(dir_size_bytes(&model_dir_for(&models_dir, id)));
            eprintln!(
                "  [DL] Done in {:.1}s | Disk: {sz}",
                t_dl.elapsed().as_secs_f32()
            );

            // Hot-switch load via AsrWorker
            let t_load = Instant::now();
            worker.load_model(
                id.to_string(),
                model_dir_for(&models_dir, id),
                runtime_dir.clone(),
                true,
            );
            loop {
                match w_rx.recv().unwrap() {
                    ModelEvent::Loading { .. } => {}
                    ModelEvent::Loaded { name, .. } => {
                        eprintln!(
                            "  [LOAD] {name} ready in {:.2}s",
                            t_load.elapsed().as_secs_f32()
                        );
                        break;
                    }
                    ModelEvent::LoadFailed { error, .. } => {
                        panic!("[{id}] load failed: {error}");
                    }
                    _ => {}
                }
            }

            // Delete previous (now inactive) model while current is loaded
            if let Some(old_id) = prev_id {
                worker.delete_model(old_id.to_string(), models_dir.clone());
                loop {
                    match w_rx.recv().unwrap() {
                        ModelEvent::Deleted { ok, message, .. } => {
                            eprintln!("  [DEL-PREV] ok={ok} {message}");
                            assert!(ok, "delete prev {old_id} failed: {message}");
                            assert!(!is_model_installed(&models_dir, find_spec(old_id).unwrap()));
                            break;
                        }
                        _ => {}
                    }
                }
            }

            // Transcribe real speech audio via AsrWorker
            worker.transcribe(samples.clone(), "auto".into(), String::new());
            loop {
                match w_rx.recv().unwrap() {
                    ModelEvent::Transcribed(res) => {
                        let formatted = crate::itn::format_cjk_ascii_spacing(
                            &crate::itn::chinese_to_num(&res.text),
                        );
                        eprintln!(
                            "  [ASR] {:.3}s | raw={} | itn={}",
                            res.latency_sec, res.text, formatted
                        );
                        assert!(
                            res.text.contains("同步会") && res.text.contains("语音识别"),
                            "[{id}] unexpected text: {}",
                            res.text
                        );
                        break;
                    }
                    ModelEvent::TranscribeError(e) => panic!("[{id}] transcribe error: {e}"),
                    _ => {}
                }
            }

            prev_id = Some(id);
        }

        // Finally, test deleting the CURRENTLY ACTIVE GPU/mmap model (qwen3-asr-1.7b-q5)
        if let Some(last_id) = prev_id {
            worker.delete_model(last_id.to_string(), models_dir.clone());
            let mut saw_unloaded = false;
            loop {
                match w_rx.recv().unwrap() {
                    ModelEvent::Unloaded => {
                        saw_unloaded = true;
                        eprintln!("  [DEL-ACTIVE] Unloaded active model {last_id} cleanly");
                    }
                    ModelEvent::Deleted { ok, message, .. } => {
                        eprintln!("  [DEL-ACTIVE] ok={ok} {message}");
                        assert!(saw_unloaded, "active model should emit Unloaded before Deleted");
                        assert!(ok, "delete active {last_id} failed: {message}");
                        assert!(!is_model_installed(&models_dir, find_spec(last_id).unwrap()));
                        break;
                    }
                    _ => {}
                }
            }
        }

        worker.stop();
        let _ = fs::remove_dir_all(&root);
        eprintln!("\n========== ALL 5 MODELS FULL MATRIX PASSED ==========");
    }
}
