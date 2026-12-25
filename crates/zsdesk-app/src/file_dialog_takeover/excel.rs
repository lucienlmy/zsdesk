//! Narrow exception for Excel's common Open dialog. Excel owns the split
//! button and its extra commands; only the ordinary Open action is mirrored.
use super::*;
use windows::{
    core::PWSTR,
    Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

fn executable_is_excel(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("excel.exe"))
}

fn is_excel_process(dialog: HWND) -> bool {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(dialog, Some(&mut pid));
    }
    if pid == 0 {
        return false;
    }
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let mut buffer = vec![0u16; 32768];
    let mut length = buffer.len() as u32;
    let result = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    result.is_ok()
        && executable_is_excel(Path::new(&String::from_utf16_lossy(
            &buffer[..length as usize],
        )))
}

pub(super) fn ordinary_open(accept: &str) -> bool {
    matches!(
        control_label(accept).as_str(),
        "open" | "打开" | "開啟" | "開く" | "öffnen" | "ouvrir" | "abrir"
    )
}

pub(super) fn tools(label: &str) -> bool {
    matches!(
        control_label(label).as_str(),
        "tools" | "工具" | "ツール" | "extras" | "outils" | "herramientas"
    )
}

pub(super) fn supported_controls(dialog: HWND, part: &Parts, kind: SelectionKind) -> bool {
    if kind != SelectionKind::Files
        || !part.shell
        || !control_visible(part.name)
        || !control_visible(part.types)
        || part.address.is_invalid()
        || class(dialog) != "#32770"
    {
        return false;
    }
    let Some(accept) = unsafe { GetDlgItem(Some(dialog), 1) }.ok().and_then(text) else {
        return false;
    };
    let Some(title) = text(dialog) else {
        return false;
    };
    ordinary_open(&accept)
        && !watcher::save_action(&control_label(&title))
        && unsafe { GetDlgItem(Some(dialog), 2) }.is_ok()
}

pub(super) fn is_open_dialog(dialog: HWND, part: &Parts, kind: SelectionKind) -> bool {
    kind == SelectionKind::Files
        && is_excel_process(dialog)
        && supported_controls(dialog, part, kind)
}

// The combo sometimes exposes just the localized format name. Do not guess
// an extension for an unknown converter or override a supplied mask.
pub(super) fn filter_pattern(label: &str) -> String {
    if label.contains(['*', '?']) {
        return pattern(label);
    }
    match control_label(label).as_str() {
        "excel workbook" | "excel 工作簿" | "excel 活頁簿" => "*.xlsx",
        "excel macro-enabled workbook" | "excel 启用宏的工作簿" | "启用宏的 excel 工作簿" => {
            "*.xlsm"
        }
        "excel binary workbook" | "excel 二进制工作簿" => "*.xlsb",
        "excel 97-2003 workbook" | "excel 97-2003 工作簿" => "*.xls",
        "all excel files" | "所有 excel 文件" | "所有excel文件" => {
            "*.xl*;*.ods;*.xml;*.csv;*.htm;*.html;*.mht;*.mhtml;*.odc"
        }
        "text files" | "文本文件" => "*.txt;*.prn;*.csv;*.tab",
        _ => "*",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifies_excel_by_image_and_only_plain_open() {
        assert!(executable_is_excel(Path::new(
            r"C:\Program Files\Microsoft Office\root\Office16\EXCEL.EXE"
        )));
        for name in ["excelcnv.exe", "fake-excel.exe", "et.exe", "winword.exe"] {
            assert!(!executable_is_excel(Path::new(name)));
        }
        for value in ["&Open", "打开(&O)", "Open (&O)"] {
            assert!(ordinary_open(value));
        }
        for value in [
            "Save As",
            "Open and Repair",
            "Open Read-Only",
            "另存为",
            "打开并修复",
            "导出",
            "选择文件夹",
        ] {
            assert!(!ordinary_open(value));
        }
    }
    #[test]
    fn workbook_filter_masks_are_not_swapped_or_lost() {
        for (label, expected) in [
            ("Excel 工作簿", "*.xlsx"),
            ("Excel Binary Workbook", "*.xlsb"),
            ("Excel Macro-Enabled Workbook", "*.xlsm"),
            ("Excel 97-2003 工作簿", "*.xls"),
            (
                "All Excel Files (*.xlsx; *.xlsm; *.xlsb; *.xls; *.csv)",
                "*.xlsx;*.xlsm;*.xlsb;*.xls;*.csv",
            ),
            ("所有文件 (*.*)", "*.*"),
            ("自定义格式", "*"),
        ] {
            assert_eq!(filter_pattern(label), expected);
        }
    }
}
