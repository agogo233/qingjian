//! 把青简设为系统默认输入法。Windows 8+ 上 TSF 输入法的「默认」由两处决定：
//! 「替代默认输入法」覆盖（`Control Panel\International\User Profile` 的 `InputMethodOverride` 值，
//! 系统设置与 `Set-WinDefaultInputMethodOverride` 写的都是它），以及用户语言列表里输入法的排序
//! （同一键各语言子键下、值名为输入法串的 DWORD 数据）。登录时覆盖优先于列表序。
//!
//! 写法是三件套（都在当前用户身份下，无需提权）：
//! - input.dll 的 `SetDefaultLayoutOrTip`：把青简设为默认输入项（MSDN 文档化导出）；
//! - 青简还不在输入法列表时，先 `InstallLayoutOrTip`（`ILOT_DEFPROFILE`）加进去并设默认；
//! - 再经 bcp47langs.dll 的 `SetInputMethodOverride` 写覆盖——只靠列表首位，重启后可能不是默认
//!   （虎符输入法用户实锤），覆盖对新会话一律生效。
//!
//! 第一版曾把青简身份写进 `Keyboard Layout\Preload`，那是死路：纯 TSF 文本服务没有 HKL
//! （`GetProfile` 对文本服务返回的 `hkl` 恒为 NULL），写进去的是空身份，那个键也只管传统键盘布局。
//! 现 [`set`] / [`remove`] 会顺手清掉旧版写坏的残留。
//!
//! 三个入口：
//!
//! - [`set`]：安装完成、设置里「立即设为默认」。
//! - [`ensure`]：Server 登录自启兜底，按配置开关。
//! - [`remove`]：卸载清理（覆盖还指向青简时恢复「使用语言列表」，顺带清旧残留）。
//!
//! 实现方式与已知边界（安全桌面、按应用记忆输入法）见 docs/notes/crate-notes.md「apps/windows」默认输入法一节。

#[cfg(test)]
mod tests;

use windows::core::{s, w, BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::FreeLibrary;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, TF_INPUTPROCESSORPROFILE,
    TF_PROFILETYPE_INPUTPROCESSOR,
};

use windows_registry::{CURRENT_USER, Type};

use crate::com::{CLSID_QINGJIAN, GUID_PROFILE, LANGID_ZH_CN};

/// 用户语言与输入法偏好的注册表根：`InputMethodOverride` 值是「替代默认输入法」覆盖，
/// 各语言子键（BCP-47 标签，zh-CN / zh-Hans-CN 等变体都存在）下、值名为输入法串的 DWORD 数据是该语言内的排序。
const USER_PROFILE: &str = r"Control Panel\International\User Profile";
/// 「替代默认输入法」覆盖的值名（空或不存在 = 「使用语言列表」）。
const OVERRIDE_VALUE: &str = "InputMethodOverride";
/// 用户输入法的启动列表——只管传统键盘布局，对 TSF 输入法无效；留着仅为清理旧版写坏的残留。
const PRELOAD: &str = r"Keyboard Layout\Preload";
/// 旧版第一版写进启动列表的空身份（纯文本服务查到的 HKL 恒为 NULL）。
const ZERO_HKL: &str = "00000000";
/// `InstallLayoutOrTip` 的 `ILOT_DEFPROFILE` 标志：加入输入法列表的同时设为默认。
const ILOT_DEFPROFILE: u32 = 0x2;

/// input.dll 导出：把输入法加入用户输入法列表（MSDN 文档化，需经 `GetProcAddress` 取指针）。
type InstallLayoutOrTip = unsafe extern "system" fn(PCWSTR, u32) -> BOOL;
/// input.dll 导出：把指定输入法设为当前用户的默认输入项（MSDN 文档化，需经 `GetProcAddress` 取指针）。
type SetDefaultLayoutOrTip = unsafe extern "system" fn(PCWSTR, u32) -> BOOL;
/// bcp47langs.dll 导出：写「替代默认输入法」覆盖，传空串恢复「使用语言列表」（系统设置走的同一条路）。
type SetInputMethodOverride = unsafe extern "system" fn(PCWSTR) -> HRESULT;

/// 把青简设为默认输入法并切到当前会话。
pub fn set() -> Result<(), String> {
    if !registered() {
        return Err("青简还没有登记成系统输入法，先装好输入法再动默认".to_owned());
    }
    let tip = tip_string();
    make_default(&tip)?;
    set_override(&tip);
    // 旧版写坏的启动列表只是残留，清不掉不耽误默认输入法
    if let Err(error) = clean_preload() {
        tracing::warn!(%error, "清理旧版写坏的输入法启动列表失败，不影响设默认");
    }
    activate();
    Ok(())
}

/// 登录兜底（Server 每次启动）：开关关着、已经是默认，两种情况都不动；
/// 其余情况设为默认，失败只记日志，不影响 Server 启动。
pub fn ensure(enabled: bool) {
    if !enabled || is_default() {
        return;
    }
    match set() {
        Ok(()) => tracing::info!("开机后把青简设为默认输入法"),
        Err(error) => tracing::warn!(%error, "开机后设为默认输入法失败，这次会话仍需手动切一次"),
    }
}

/// 系统默认输入法是不是青简：先看「替代默认输入法」覆盖，空则看首个语言里青简是不是第一位。
/// 判定从严：宁可误否（登录兜底会幂等重设一次，无害），不可误是（那会跳过设置，重启后又不是默认了）。
pub fn is_default() -> bool {
    let tip = tip_string();
    match read_override() {
        Some(current) => same_tip(&current, &tip),
        None => first_language_default(&tip),
    }
}

/// 卸载清理：覆盖还指向青简时恢复「使用语言列表」，再清掉旧版写进启动列表的残留。
/// 青简没登记成输入法时无从比对（调用方在反注册输入法之前调）。
pub fn remove() -> Result<(), String> {
    clear_override();
    clean_preload().map_err(|error| format!("清理输入法启动列表失败：{error}"))
}

/// 青简的输入法标识串："0804:{CLSID}{PROFILE}"（`InstallLayoutOrTip` 的格式：语言号、CLSID、Profile
/// 直拼并各带花括号，CLSID 与 Profile 之间没有冒号；`{:?}` 输出的 GUID 本身不带花括号，这里补上）。
/// 比较时大小写视作同一家。
fn tip_string() -> String {
    format!("{:04X}:{{{:?}}}{{{:?}}}", LANGID_ZH_CN, CLSID_QINGJIAN, GUID_PROFILE)
}

/// 两条输入法标识串是不是同一个输入法。
fn same_tip(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// 把青简设为默认输入项：不在输入法列表时先加进去（加不进去多见于没装中文语言），
/// 再走 `SetDefaultLayoutOrTip`（两条路都设上，幂等）。
fn make_default(tip: &str) -> Result<(), String> {
    // SAFETY: 系统 DLL，按 System32 路径加载（MSDN 建议，防路径劫持），用完即卸。
    let module = unsafe { LoadLibraryExW(w!("input.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|_| "加载 input.dll 失败".to_owned())?;
    let install: Option<InstallLayoutOrTip> =
        // SAFETY: 导出名固定，来自系统 DLL；FARPROC 与目标原型同为裸函数指针，签名照系统导出的原型
        unsafe { GetProcAddress(module, s!("InstallLayoutOrTip")) }
            .map(|farproc| unsafe { std::mem::transmute::<_, InstallLayoutOrTip>(farproc) });
    let set_default: Option<SetDefaultLayoutOrTip> =
        // SAFETY: 同上。
        unsafe { GetProcAddress(module, s!("SetDefaultLayoutOrTip")) }
            .map(|farproc| unsafe { std::mem::transmute::<_, SetDefaultLayoutOrTip>(farproc) });
    let wide = wide_z(tip);
    let result = match (install, set_default) {
        (Some(install), Some(set_default)) => (|| {
            if !enabled(tip) {
                // SAFETY: 传以 0 结尾的青简标识串，标志位是「加入并设默认」。
                if !unsafe { install(PCWSTR(wide.as_ptr()), ILOT_DEFPROFILE) }.as_bool() {
                    return Err("无法把青简加入输入法列表，请先在系统设置里装好中文（简体）语言".to_owned());
                }
            }
            // SAFETY: 同上；标志 0 = 正常应用（含当前会话）。
            if !unsafe { set_default(PCWSTR(wide.as_ptr()), 0) }.as_bool() {
                return Err("系统拒绝了设为默认输入法，请在系统设置里手动调整".to_owned());
            }
            Ok(())
        })(),
        _ => Err("input.dll 没有导出设默认输入法的入口，请在系统设置里手动调整".to_owned()),
    };
    // SAFETY: 与上面的 LoadLibraryExW 配对。
    let _ = unsafe { FreeLibrary(module) };
    result
}

/// 经 bcp47langs.dll 的系统入口写「替代默认输入法」；拿不到导出或调用失败就直写注册表值。
/// 这层是重启保险（默认已由列表排序决定），失败只记日志。
fn set_override(tip: &str) {
    if !set_override_via_api(&wide_z(tip))
        && let Err(error) =
            CURRENT_USER.create(USER_PROFILE).and_then(|key| key.set_string(OVERRIDE_VALUE, tip))
    {
        tracing::warn!(%error, "写「替代默认输入法」失败，重启后可能不是默认");
    }
}

/// 写覆盖的系统入口（设置与卸载清理共用），传空串即恢复「使用语言列表」。
fn set_override_via_api(wide: &[u16]) -> bool {
    // SAFETY: 系统 DLL，按 System32 路径加载，用完即卸。
    let Ok(module) = (unsafe { LoadLibraryExW(w!("bcp47langs.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) })
    else {
        return false;
    };
    let set: Option<SetInputMethodOverride> =
        // SAFETY: 导出名固定，来自系统 DLL；FARPROC 与目标原型同为裸函数指针，签名照系统导出的原型
        unsafe { GetProcAddress(module, s!("SetInputMethodOverride")) }
            .map(|farproc| unsafe { std::mem::transmute::<_, SetInputMethodOverride>(farproc) });
    let applied = set.is_some_and(|set| {
        // SAFETY: 传以 0 结尾的标识串（空串同样是合法输入）。
        unsafe { set(PCWSTR(wide.as_ptr())) }.is_ok()
    });
    // SAFETY: 与上面的 LoadLibraryExW 配对。
    let _ = unsafe { FreeLibrary(module) };
    applied
}

/// 覆盖还指向青简时恢复「使用语言列表」；指向别的输入法时不动——那是用户自己的选择。
fn clear_override() {
    let tip = tip_string();
    if !read_override().is_some_and(|current| same_tip(&current, &tip)) {
        return;
    }
    if !set_override_via_api(&wide_z("")) {
        let _ = CURRENT_USER
            .open(USER_PROFILE)
            .and_then(|key| key.remove_value(OVERRIDE_VALUE));
    }
}

/// 读「替代默认输入法」覆盖；没有或是空（=「使用语言列表」）按 None 算。
fn read_override() -> Option<String> {
    let value = CURRENT_USER.open(USER_PROFILE).ok()?.get_string(OVERRIDE_VALUE).ok()?;
    (!value.is_empty()).then_some(value)
}

/// 首个语言（`Languages` 列表第一项，系统的默认语言）的输入法排序里青简是不是第一位。
fn first_language_default(tip: &str) -> bool {
    let Some(language) = first_language() else { return false };
    let Ok(key) = CURRENT_USER.open(format!("{USER_PROFILE}\\{language}")) else { return false };
    let mut inputs: Vec<(String, u32)> = Vec::new();
    for (name, value) in key.values().ok().into_iter().flatten() {
        // 输入法条目的值名带冒号（如 "0804:{...}{...}"）、DWORD 数据是排序；CachedLanguageName 之类的字符串值跳过
        if name.contains(':') {
            if let Ok(order) = u32::try_from(value) {
                inputs.push((name, order));
            }
        }
    }
    first_of(&inputs, tip)
}

/// 用户语言列表的第一项（REG_MULTI_SZ）——系统把它当默认语言，登录默认输入法从这里选。
fn first_language() -> Option<String> {
    let key = CURRENT_USER.open(USER_PROFILE).ok()?;
    let value = key.get_value("Languages").ok()?;
    if value.ty() != Type::MultiString {
        return None;
    }
    split_multi_z(value.as_wide()).into_iter().next()
}

/// 青简在不在用户输入法列表：扫每个语言子键的值名（子键名是 BCP-47 标签，有变体，不能写死）。
fn enabled(tip: &str) -> bool {
    let Ok(profiles) = CURRENT_USER.open(USER_PROFILE) else { return false };
    for language in profiles.keys().ok().into_iter().flatten() {
        let Ok(key) = CURRENT_USER.open(format!("{USER_PROFILE}\\{language}")) else { continue };
        let listed = key
            .values()
            .ok()
            .into_iter()
            .flatten()
            .any(|(name, _)| same_tip(&name, tip));
        if listed {
            return true;
        }
    }
    false
}

/// 旧版把空身份写进了启动列表第一项（对输入法无效还占位）；删掉空身份、其余按原顺序重排即恢复原状。
/// 只在有变化时写回。
fn clean_preload() -> windows::core::Result<()> {
    let existing = read_preload();
    let kept = drop_zero_hkl(&existing);
    if kept.len() != existing.len() {
        write_preload(&kept)?;
    }
    Ok(())
}

/// 删掉空身份条目，其余按原顺序留下（纯函数；没有匹配时原样返回）。
fn drop_zero_hkl(existing: &[String]) -> Vec<String> {
    existing
        .iter()
        .filter(|hkl| !same_tip(hkl, ZERO_HKL))
        .cloned()
        .collect()
}

/// REG_MULTI_SZ 的宽字符数据拆成字符串列表（段间单 0、整体双 0 结尾；纯函数）。
fn split_multi_z(wide: &[u16]) -> Vec<String> {
    wide.split(|&unit| unit == 0)
        .filter(|segment| !segment.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

/// 输入法排序里青简是不是第一位（值名是输入法串、DWORD 是排序号；纯函数）。
/// 别人必须严格更大：并列最小按「不是第一」算，宁可误否（见 [`is_default`]）。
fn first_of(inputs: &[(String, u32)], tip: &str) -> bool {
    let Some(&(_, ours)) = inputs.iter().find(|(name, _)| same_tip(name, tip)) else {
        return false;
    };
    inputs.iter().all(|(_, order)| *order > ours)
}

/// 当前会话切到青简（等同在输入法栏里选它一次）；失败不阻断，默认输入法已经写好了。
/// TSF 文本服务只有 `ActivateProfile` 能激活，`LoadKeyboardLayoutW` 那套只管传统键盘布局。
fn activate() {
    if let Err(error) = com_activate() {
        tracing::warn!(%error, "当前会话切到青简失败，这次要手动切一次");
    }
}

/// 经 TSF 把青简便认为当前激活的输入法档案。
fn com_activate() -> windows::core::Result<()> {
    com_scope(|| {
        let profiles = manager()?;
        let profile = query(&profiles)?;
        // SAFETY: 句柄、CLSID、GUID 都来自青简登记过的档案。
        unsafe {
            profiles.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                LANGID_ZH_CN,
                &CLSID_QINGJIAN,
                &GUID_PROFILE,
                profile.hkl,
                0,
            )
        }
    })
}

/// 青简登记成系统输入法了没有（没登记时 TSF 查不到档案，设默认无从谈起）。
fn registered() -> bool {
    com_scope(|| query(&manager()?).map(|_| ())).is_ok()
}

/// TSF 的输入法档案管理器（与自注册同一个 COM 类）。
fn manager() -> windows::core::Result<ITfInputProcessorProfileMgr> {
    // SAFETY: 进程内 COM 类，regsvr32 同为套间线程模式。
    unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }
}

/// 查青简的输入法档案（查得到即已登记成输入法）。没登记成输入法时 HRESULT 是失败。
fn query(profiles: &ITfInputProcessorProfileMgr) -> windows::core::Result<TF_INPUTPROCESSORPROFILE> {
    // SAFETY: 纯数据结构，zeroed 合法；替代布局给空表示「不限」。
    let mut profile: TF_INPUTPROCESSORPROFILE = unsafe { std::mem::zeroed() };
    unsafe {
        profiles.GetProfile(
            TF_PROFILETYPE_INPUTPROCESSOR,
            LANGID_ZH_CN,
            &CLSID_QINGJIAN,
            &GUID_PROFILE,
            HKL(std::ptr::null_mut()),
            &mut profile,
        )
    }?;
    Ok(profile)
}

/// 跑一次 COM 调用：按套间线程初始化，完了配对反初始化（调用进程已初始化过的除外）。
fn com_scope<T>(body: impl FnOnce() -> windows::core::Result<T>) -> windows::core::Result<T> {
    // SAFETY: 配对反初始化，见 registry 里同样的写法。
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = body();
    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

/// 读启动列表（键不存在按空返回），按值名里的顺序号排；非数字的名（写坏的）垫底。
fn read_preload() -> Vec<String> {
    let Ok(key) = CURRENT_USER.open(PRELOAD) else {
        return Vec::new();
    };
    let mut numbered: Vec<(usize, String)> = key
        .values()
        .ok()
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.ty() == Type::String)
        .map(|(name, value)| (name.parse::<usize>().unwrap_or(usize::MAX), wide_string(&value)))
        .filter(|(_, hkl)| !hkl.is_empty())
        .collect();
    numbered.sort_by_key(|(order, _)| *order);
    numbered.into_iter().map(|(_, hkl)| hkl).collect()
}

/// 按顺序写回启动列表：顺序号之外的名（写坏的、多出来的）先删，再按 1..n 重写。
fn write_preload(hkls: &[String]) -> windows::core::Result<()> {
    let key = CURRENT_USER.create(PRELOAD)?;
    // 先收名字再删：枚举中途改键会打乱迭代
    let stale: Vec<String> = key
        .values()
        .ok()
        .into_iter()
        .flatten()
        .map(|(name, _)| name)
        .filter(|name| !(1..=hkls.len()).any(|slot| &slot.to_string() == name))
        .collect();
    for name in stale {
        key.remove_value(name)?;
    }
    for (index, hkl) in hkls.iter().enumerate() {
        key.set_string((index + 1).to_string(), hkl)?;
    }
    Ok(())
}

/// 注册表字符串值（宽字符、以 0 结尾）转 String。
fn wide_string(value: &windows_registry::Value) -> String {
    let wide = value.as_wide();
    let end = wide.iter().position(|&unit| unit == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// 以 0 结尾的宽字符串（与 com::registry 同款写法）。
fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
