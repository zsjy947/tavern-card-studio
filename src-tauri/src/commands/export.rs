//! 导出目录管理与文件落盘（全局导出目录，默认 exe 同级 data/exports/）

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;

/// 进程内已注册的导出目录（TCS-R3-01）：write_export 只写已注册目录。
/// 前端导出前先 set_export_dir（值来自 export_dir / pick_export_dir 的返回），
/// write_export 校验 dir 与注册值一致，防止 dir 被篡改后写任意位置。
static REGISTERED_EXPORT_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 进程内记录的用户最近一次 pick_export_dir 结果：
/// set_export_dir 只接受 Rust 侧计算出的 export_dir、这里记录的值，
/// 或授权记录（app 数据目录 export_dir.approved）内的目录——
/// 否则渲染进程（含 XSS 场景）可注册任意目录（如启动文件夹）再写文件持久化。
static LAST_PICKED_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// 授权记录文件：每行一个用户经系统对话框选过的导出目录（pick_export_dir
/// 选中时原子写入）。跨会话白名单的依据——只有 Rust 侧对话框结果才会写入，
/// 渲染进程无法伪造，54fdca7 的安全意图（不能注册任意路径）保持不变。
const APPROVED_FILE_NAME: &str = "export_dir.approved";

/// 授权记录路径（app 数据目录）。
fn approved_record_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join(APPROVED_FILE_NAME))
}

/// 目录路径规范化（仅用于比较）：折叠冗余分隔符；Windows 语义下大小写不敏感。
fn normalize_dir(p: &Path) -> String {
    let s = p.components().collect::<PathBuf>().to_string_lossy().into_owned();
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// 读取授权记录（文件缺失/不可读 = 空清单；每行一个目录）。
fn read_approved_dirs(record: &Path) -> Vec<PathBuf> {
    std::fs::read_to_string(record)
        .map(|s| s.lines().map(PathBuf::from).collect())
        .unwrap_or_default()
}

/// 追加授权目录（已授权过则跳过，保持既有顺序）：tmp 写入 + rename 原子换入。
fn record_approved_dir(record: &Path, dir: &Path) -> std::io::Result<()> {
    let norm = normalize_dir(dir);
    let mut lines: Vec<String> = std::fs::read_to_string(record)
        .unwrap_or_default()
        .lines()
        .map(Into::into)
        .collect();
    if lines.iter().any(|l| normalize_dir(Path::new(l)) == norm) {
        return Ok(());
    }
    lines.push(dir.to_string_lossy().into_owned());
    if let Some(parent) = record.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = record.with_extension("tmp");
    std::fs::write(&tmp, format!("{}\n", lines.join("\n")))?;
    std::fs::rename(&tmp, record)
}

/// 白名单判定：默认目录 ∪ 授权记录 ∪ 进程内 LAST_PICKED_DIR（规范化比较）。
fn dir_allowed(p: &Path, default_dir: &Path, approved: &[PathBuf], last_picked: Option<&Path>) -> bool {
    let target = normalize_dir(p);
    if target == normalize_dir(default_dir) {
        return true;
    }
    if approved.iter().any(|d| normalize_dir(d) == target) {
        return true;
    }
    last_picked.map(|d| normalize_dir(d) == target).unwrap_or(false)
}

/// 注册导出目录：仅接受 Rust 侧计算的默认导出目录、用户经系统对话框选择的
/// 目录（进程内记录），或授权记录内的目录（此前对话框选择的持久化）。
/// 任意绝对路径一律拒绝。
#[tauri::command]
pub async fn set_export_dir(app: tauri::AppHandle, dir: String) -> Result<(), String> {
    let p = PathBuf::from(&dir);
    let default_dir = ensure_export_dir(&app)?;
    let last_picked = LAST_PICKED_DIR
        .lock()
        .map_err(|e| format!("导出目录状态锁异常：{e}"))?
        .clone();
    let approved = approved_record_path(&app)
        .map(|record| read_approved_dirs(&record))
        .unwrap_or_default();
    if !dir_allowed(&p, &default_dir, &approved, last_picked.as_deref()) {
        return Err(format!(
            "导出目录不被允许：{dir}（仅默认目录、对话框选择或此前授权过的目录）"
        ));
    }
    let meta = std::fs::metadata(&p).map_err(|e| format!("导出目录不可访问：{e}"))?;
    if !meta.is_dir() {
        return Err(format!("导出目录不是文件夹：{dir}"));
    }
    *REGISTERED_EXPORT_DIR
        .lock()
        .map_err(|e| format!("导出目录状态锁异常：{e}"))? = Some(p);
    Ok(())
}

/// 取已注册目录并校验调用方传入的 dir 与之一致（未注册/不符都拒绝）。
fn registered_export_dir(dir: &str) -> Result<PathBuf, String> {
    let guard = REGISTERED_EXPORT_DIR.lock().map_err(|e| e.to_string())?;
    match guard.as_ref() {
        Some(p) if Path::new(dir) == p.as_path() => Ok(p.clone()),
        Some(_) => Err(format!("导出目录与已注册值不符：{dir}（请先 set_export_dir）")),
        None => Err("导出目录未注册（请先 set_export_dir）".into()),
    }
}

/// 导出目录：便携优先（exe 同级 data/exports/，与 studio.db 同源），
/// 目录不可建时回退 AppData/exports。目录不存在时自动创建。
#[tauri::command]
pub async fn export_dir(app: tauri::AppHandle) -> Result<String, String> {
    ensure_export_dir(&app).map(|p| p.to_string_lossy().into_owned())
}

fn ensure_export_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let exports = dir.join("data").join("exports");
            if std::fs::create_dir_all(&exports).is_ok() {
                return Ok(exports);
            }
        }
    }
    let fallback = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("exports");
    std::fs::create_dir_all(&fallback).map_err(|e| e.to_string())?;
    Ok(fallback)
}

/// 文件夹选择对话框（起始目录 start_dir 可空）。返回用户选择；取消返回 None。
#[tauri::command]
pub async fn pick_export_dir(
    app: tauri::AppHandle,
    start_dir: Option<String>,
) -> Result<Option<String>, String> {
    // blocking 对话框放 blocking 线程，避免卡 async runtime 与主线程
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut builder = handle.dialog().file().set_title("选择导出文件夹");
        if let Some(dir) = &start_dir {
            if Path::new(dir).is_dir() {
                builder = builder.set_directory(dir);
            }
        }
        match builder.blocking_pick_folder() {
            Some(fp) => fp
                .into_path()
                .map(|p| {
                    if let Ok(mut guard) = LAST_PICKED_DIR.lock() {
                        *guard = Some(p.clone());
                    }
                    // 授权入册（跨会话）：只有用户经系统对话框选过的目录才写入记录
                    if let Ok(record) = approved_record_path(&handle) {
                        let _ = record_approved_dir(&record, &p);
                    }
                    Some(p.to_string_lossy().into_owned())
                })
                .map_err(|e| e.to_string()),
            None => Ok(None),
        }
    })
    .await
    .map_err(|e| format!("对话框任务失败：{e}"))?
}

/// 导出文件名清洗：拒绝路径分隔符、Windows 保留字符与设备名、控制字符；
/// 保留中文等 Unicode 字符。末尾的空格/点去除（Windows 语义）。
pub fn safe_export_file_name(name: &str) -> Result<String, String> {
    let bad: Vec<char> = name
        .chars()
        .filter(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
        .collect();
    if !bad.is_empty() {
        return Err(format!("文件名含非法字符：{}", bad.iter().collect::<String>()));
    }
    let trimmed = name.trim().trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() || trimmed.starts_with('.') {
        return Err(format!("非法导出文件名：{name}"));
    }
    if trimmed.len() > 200 {
        return Err("文件名过长（>200 字节）".into());
    }
    let upper = trimmed.to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"];
    let stem = upper.split('.').next().unwrap_or("");
    let is_com = stem.starts_with("COM") && stem[3..].chars().all(|c| c.is_ascii_digit());
    let is_lpt = stem.starts_with("LPT") && stem[3..].chars().all(|c| c.is_ascii_digit());
    if reserved.contains(&stem) || ((is_com || is_lpt) && stem.len() > 3 && stem.len() <= 5) {
        return Err(format!("文件名使用了 Windows 保留设备名：{stem}"));
    }
    Ok(trimmed.to_string())
}

/// 写出导出文件（base64 传参，与 font_write 同机制）。返回完整路径。
/// dir 必须与进程内已注册的导出目录一致（前端导出前先 set_export_dir，TCS-R3-01）。
#[tauri::command]
pub async fn write_export(dir: String, file_name: String, b64: String) -> Result<String, String> {
    use base64::Engine as _;
    let safe = safe_export_file_name(&file_name)?;
    let dir_path = registered_export_dir(&dir)?;
    std::fs::create_dir_all(&dir_path).map_err(|e| format!("导出目录不可用：{e}"))?;
    let path = dir_path.join(&safe);
    if path.parent() != Some(dir_path.as_path()) {
        return Err("路径越界".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("base64 解码失败：{e}"))?;
    std::fs::write(&path, bytes).map_err(|e| format!("写入失败：{e}"))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 在系统文件管理器中打开目录。
#[tauri::command]
pub async fn open_dir(dir: String) -> Result<(), String> {
    if !Path::new(&dir).is_dir() {
        return Err("目录不存在".into());
    }
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(&dir)
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{dir_allowed, normalize_dir, read_approved_dirs, record_approved_dir, safe_export_file_name};
    use std::path::{Path, PathBuf};

    #[test]
    fn accepts_common_and_unicode_names() {
        assert!(safe_export_file_name("card.json").is_ok());
        assert!(safe_export_file_name("林婉_v1.png").is_ok());
        assert!(safe_export_file_name("TavernCard Studio_0.1.0_x64-setup.exe").is_ok());
        assert!(safe_export_file_name("cards-20260926.zip ").is_ok()); // 尾空格去除
    }

    #[test]
    fn rejects_separators_and_reserved() {
        assert!(safe_export_file_name("a/b.png").is_err());
        assert!(safe_export_file_name("a\\b.png").is_err());
        assert!(safe_export_file_name("a:b.png").is_err());
        assert!(safe_export_file_name("a?b*\"<c>|.png").is_err());
        assert!(safe_export_file_name("").is_err());
        assert!(safe_export_file_name("   ").is_err());
        assert!(safe_export_file_name("..").is_err());
        assert!(safe_export_file_name(".hidden").is_err());
        assert!(safe_export_file_name("CON").is_err());
        assert!(safe_export_file_name("com1.txt").is_err());
        assert!(safe_export_file_name("lpt9.zip").is_err());
        // COM + 非数字不是保留名
        assert!(safe_export_file_name("company.txt").is_ok());
    }

    #[test]
    fn dir_allowed_covers_default_record_and_last_picked() {
        let default_dir = PathBuf::from(if cfg!(windows) { r"C:\app\data\exports" } else { "/tmp/app/exports" });
        let approved = vec![PathBuf::from(if cfg!(windows) { r"D:\Export\卡片" } else { "/tmp/Export/卡片" })];
        // 默认目录恒允许（记录为空、无进程内选择）
        assert!(dir_allowed(&default_dir, &default_dir, &[], None));
        // 授权记录命中：尾分隔符折叠（Windows 下另含大小写不敏感）
        let with_sep = PathBuf::from(if cfg!(windows) { r"d:\export\卡片\" } else { "/tmp/Export/卡片/" });
        assert!(dir_allowed(&with_sep, &default_dir, &approved, None));
        // 进程内对话框选择命中（同样走规范化比较）
        assert!(dir_allowed(Path::new("/tmp/now"), &default_dir, &[], Some(Path::new("/tmp/now/"))));
        // 未命中即拒绝：任意绝对路径（如启动文件夹）仍不可注册（保持 54fdca7 安全意图）
        let startup = if cfg!(windows) {
            r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Startup"
        } else {
            "/home/x/.config/autostart"
        };
        assert!(!dir_allowed(Path::new(startup), &default_dir, &approved, None));
    }

    #[test]
    fn approved_record_roundtrip_dedupe_and_missing_file() {
        let base = std::env::temp_dir().join(format!("tcs_export_rs_{}", std::process::id()));
        let record = base.join("export_dir.approved");
        let _ = std::fs::remove_dir_all(&base);
        // 文件缺失 = 空清单
        assert!(read_approved_dirs(&record).is_empty());
        let a = base.join("a_dir");
        let b = base.join("b_dir");
        record_approved_dir(&record, &a).unwrap();
        record_approved_dir(&record, &b).unwrap();
        assert_eq!(read_approved_dirs(&record), vec![a.clone(), b.clone()]);
        // 重复写入按规范化去重，不产生重复行
        record_approved_dir(&record, &a).unwrap();
        assert_eq!(read_approved_dirs(&record), vec![a, b]);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn normalize_dir_folds_trailing_separator() {
        assert_eq!(normalize_dir(Path::new("/tmp/exp/")), normalize_dir(Path::new("/tmp/exp")));
    }
}
