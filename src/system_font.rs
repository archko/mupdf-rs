use std::ffi::CStr;
use std::os::raw::{c_char, c_int};
use std::ptr;
use std::collections::HashMap;
use std::sync::Mutex;

use once_cell::sync::Lazy;
use font_kit::family_name::FamilyName;
use font_kit::handle::Handle;
use font_kit::properties::{Properties, Style, Weight};
use font_kit::source::SystemSource;

use crate::font::Font;
#[cfg(windows)]
use crate::CjkFontOrdering;

use mupdf_sys::*;

// --- 全局静态资源 ---
// 缓存 SystemSource，避免在 Windows 上反复初始化导致的性能下降
static FONT_SOURCE: Lazy<SystemSource> = Lazy::new(SystemSource::new);

// 定义缓存 Key
#[derive(Hash, Eq, PartialEq)]
struct FontCacheKey {
    script: i32,
    language: i32,
    serif: i32,
    bold: i32,
    italic: i32,
}

// 全局静态缓存：存储已经创建好的 fz_font 原生指针
static FONT_CACHE: Lazy<Mutex<HashMap<FontCacheKey, usize>>> = Lazy::new(|| {
    Mutex::new(HashMap::new())
});

pub(crate) unsafe extern "C" fn load_system_font(
    ctx: *mut fz_context,
    name: *const c_char,
    bold: c_int,
    italic: c_int,
    needs_exact_metrics: c_int,
) -> *mut fz_font {
    if let Ok(name_str) = CStr::from_ptr(name).to_str() {
        let handle = match FONT_SOURCE.select_by_postscript_name(name_str) {
            Ok(handle) => Ok(handle),
            Err(_) => {
                let mut temp_name = name_str.to_string();
                for suffix in &["MT", "PS", "IdentityH"] {
                    if temp_name.ends_with(suffix) {
                        temp_name = temp_name.strip_suffix(suffix).unwrap_or(&temp_name).to_string();
                    }
                }
                let mut properties = Properties::new();
                properties.weight(if bold == 1 { Weight::BOLD } else { Weight::NORMAL })
                          .style(if italic == 1 { Style::Italic } else { Style::Normal });
                
                FONT_SOURCE.select_best_match(&[FamilyName::Title(temp_name)], &properties)
            }
        };

        if let Ok(handle) = handle {
            let font_index = match handle {
                Handle::Path { font_index, .. } => font_index,
                Handle::Memory { font_index, .. } => font_index,
            };
            if let Ok(f) = handle.load() {
                if let Some(font_data) = f.copy_font_data() {
                    if let Ok(font) = Font::from_bytes_with_index(&f.family_name(), font_index as i32, &font_data) {
                        if needs_exact_metrics == 1 && ((bold == 1 && !font.is_bold()) || (italic == 1 && !font.is_italic())) {
                            return ptr::null_mut();
                        }
                        fz_keep_font(ctx, font.inner);
                        return font.inner;
                    }
                }
            }
        }
    }
    ptr::null_mut()
}

#[cfg(windows)]
unsafe fn load_font_by_names(ctx: *mut fz_context, names: &[&str]) -> *mut fz_font {
    for name in names {
        let c_name = CString::new(*name).unwrap();
        let font = load_system_font(ctx, c_name.as_ptr(), 0, 0, 0);
        if !font.is_null() {
            return font;
        }
    }
    ptr::null_mut()
}

#[cfg(windows)]
pub unsafe extern "C" fn load_system_cjk_font(
    ctx: *mut fz_context,
    name: *const c_char,
    ordering: c_int,
    serif: c_int,
) -> *mut fz_font {
    // 1. 尝试按名称加载
    let font = load_system_font(ctx, name, 0, 0, 0);
    if !font.is_null() {
        return font;
    }

    // 2. 尝试 Windows 预设名称
    let mut fallback_font = ptr::null_mut();
    if let Ok(ord) = CjkFontOrdering::try_from(ordering) {
        if serif == 1 {
            match ord {
                CjkFontOrdering::AdobeCns => fallback_font = load_font_by_names(ctx, &["MingLiU"]),
                CjkFontOrdering::AdobeGb => fallback_font = load_font_by_names(ctx, &["SimSun", "STSong"]),
                CjkFontOrdering::AdobeJapan => fallback_font = load_font_by_names(ctx, &["MS-Mincho"]),
                CjkFontOrdering::AdobeKorea => fallback_font = load_font_by_names(ctx, &["Batang"]),
            }
        } else {
            match ord {
                CjkFontOrdering::AdobeCns => fallback_font = load_font_by_names(ctx, &["DFKaiShu-SB-Estd-BF"]),
                CjkFontOrdering::AdobeGb => fallback_font = load_font_by_names(ctx, &["SimSun", "Microsoft YaHei", "SimHei", "KaiTi"]),
                CjkFontOrdering::AdobeJapan => fallback_font = load_font_by_names(ctx, &["MS-Gothic"]),
                CjkFontOrdering::AdobeKorea => fallback_font = load_font_by_names(ctx, &["Gulim"]),
            }
        }
    }

    if !fallback_font.is_null() {
        return fallback_font;
    }

    // 3. 映射逻辑
    let (script, language) = match ordering as u32 {
        mupdf_sys::FZ_ADOBE_CNS => (35, FZ_LANG_zh_Hant as c_int),   // UCDN_SCRIPT_HAN = 35
        mupdf_sys::FZ_ADOBE_GB => (35, FZ_LANG_zh_Hans as c_int),
        mupdf_sys::FZ_ADOBE_JAPAN => (35, FZ_LANG_ja as c_int),
        mupdf_sys::FZ_ADOBE_KOREA => (24, FZ_LANG_ko as c_int),      // UCDN_SCRIPT_HANGUL = 24
        _ => (35, FZ_LANG_zh_Hans as c_int),
    };

    load_system_fallback_font(ctx, script, language, serif, 0, 0)
}

#[cfg(not(windows))]
pub(crate) unsafe extern "C" fn load_system_cjk_font(
    ctx: *mut fz_context,
    name: *const c_char,
    ordering: c_int,
    serif: c_int,
) -> *mut fz_font {
    let font = load_system_font(ctx, name, 0, 0, 0);
    if !font.is_null() {
        return font;
    }

    let (script, language) = match ordering as u32 {
        mupdf_sys::FZ_ADOBE_CNS => (35, FZ_LANG_zh_Hant as c_int),
        mupdf_sys::FZ_ADOBE_GB => (35, FZ_LANG_zh_Hans as c_int),
        mupdf_sys::FZ_ADOBE_JAPAN => (35, FZ_LANG_ja as c_int),
        mupdf_sys::FZ_ADOBE_KOREA => (24, FZ_LANG_ko as c_int),
        _ => (35, FZ_LANG_zh_Hans as c_int),
    };

    load_system_fallback_font(ctx, script, language, serif, 0, 0)
}

pub(crate) unsafe extern "C" fn load_system_fallback_font(
    _ctx: *mut fz_context,
    _script: c_int,
    _language: c_int,
    _serif: c_int,
    _bold: c_int,
    _italic: c_int,
) -> *mut fz_font {
    let effective_lang = if [35, 32, 33, 24].contains(&(_script as u32)) {
        0 
    } else {
        _language
    };

    let key = FontCacheKey {
        script: _script, 
        language: effective_lang, // 使用归一化后的 lang
        serif: _serif, 
        bold: _bold, 
        italic: _italic,
    };

    // 1. 查缓存
    {
        let cache = FONT_CACHE.lock().unwrap();
        if let Some(&font_ptr) = cache.get(&key) {
            let ptr = font_ptr as *mut fz_font;
            fz_keep_font(_ctx, ptr);
            return ptr;
        }
    }
    //println!("Starting load_system_fallback_font with script: {}, language: {}, serif: {}, bold: {}, italic: {}", _script, _language, _serif, _bold, _italic);

    // 2. 匹配逻辑 (保留你原本的优先级列表)
    let family_names = match _script as u32 {
        35 => { // HAN
            match _language {
                lang if lang == FZ_LANG_ja as c_int => {
                    if _serif == 1 {
                        vec![FamilyName::Title("MS-Mincho".to_string()), FamilyName::Title("Noto Serif CJK JP".to_string())]
                    } else {
                        vec![FamilyName::Title("MS-Gothic".to_string()), FamilyName::Title("Noto Sans CJK JP".to_string())]
                    }
                }
                lang if lang == FZ_LANG_ko as c_int => {
                    if _serif == 1 { vec![FamilyName::Title("Batang".to_string())] } 
                    else { vec![FamilyName::Title("Gulim".to_string()), FamilyName::Title("Malgun Gothic".to_string())] }
                }
                lang if lang == FZ_LANG_zh_Hans as c_int => {
                    if _serif == 1 {
                        vec![FamilyName::Title("SimSun".to_string()), FamilyName::Title("Songti SC".to_string()), FamilyName::Title("宋体".to_string())]
                    } else {
                        vec![FamilyName::Title("SimSun".to_string()), FamilyName::Title("Microsoft YaHei".to_string()), FamilyName::Title("PingFang SC".to_string()), FamilyName::Title("SimHei".to_string())]
                    }
                }
                _ => {
                    if _serif == 1 { vec![FamilyName::Title("MingLiU".to_string())] }
                    else { vec![FamilyName::Title("Microsoft JhengHei".to_string())] }
                }
            }
        }
        32 | 33 => vec![FamilyName::Title("MS-Gothic".to_string())], // Hiragana/Katakana
        24 => vec![FamilyName::Title("Gulim".to_string())],          // Hangul
        _ => vec![if _serif == 1 { FamilyName::Serif } else { FamilyName::SansSerif }]
    };

    let mut properties = Properties::new();
    properties.weight(if _bold == 1 { Weight::BOLD } else { Weight::NORMAL })
              .style(if _italic == 1 { Style::Italic } else { Style::Normal });

    // 3. 加载并存入缓存
    if let Ok(handle) = FONT_SOURCE.select_best_match(&family_names, &properties) {
        let font_index = match handle {
            Handle::Path { font_index, .. } => font_index,
            Handle::Memory { font_index, .. } => font_index,
        };

        if let Ok(f) = handle.load() {
            if let Some(font_data) = f.copy_font_data() {
                if let Ok(font) = Font::from_bytes_with_index(&f.family_name(), font_index as i32, &font_data) {
                    println!("Found font: family={}, index={}", f.family_name(), font_index);
                    let ptr = font.inner;
                    let mut cache = FONT_CACHE.lock().unwrap();
                    fz_keep_font(_ctx, ptr); // 缓存持有
                    cache.insert(key, ptr as usize);
                    fz_keep_font(_ctx, ptr); // 返回持有
                    return ptr;
                }
            }
        }
    }
    ptr::null_mut()
}
