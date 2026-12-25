//! Read-only Shell properties for the adjustable pane. This runs in the
//! disposable preview host. Layout and painting use only the cached values.
use super::*;
use std::os::windows::fs::MetadataExt;
use windows::Win32::{
    Foundation::PROPERTYKEY,
    System::Com::{CoTaskMemFree, StructuredStorage::PropVariantClear},
    UI::{
        Controls::SetScrollInfo,
        Shell::{
            IShellItem2,
            PropertiesSystem::{
                IPropertyDescription, IPropertyDescriptionList, IPropertyStore,
                PSGetPropertyDescription, PSGetPropertyKeyFromName, GPS_DEFAULT, PDFF_DEFAULT,
            },
            SHCreateItemFromParsingName,
        },
    },
};
use zsdesk_core::i18n::text as tr;

pub(super) struct Panel {
    pub(super) title: String,
    kind: String,
    image: Option<ImagePreview>,
    fields: Vec<(String, String)>,
    offset: Cell<i32>,
    wheel: Cell<i32>,
}

fn shell_text(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let text = unsafe { ptr.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(ptr.0.cast())) };
    text.trim().chars().take(512).collect()
}

fn key(name: &str) -> Option<PROPERTYKEY> {
    let mut key = PROPERTYKEY::default();
    unsafe { PSGetPropertyKeyFromName(PCWSTR(wide(name).as_ptr()), &mut key) }.ok()?;
    Some(key)
}

fn description(name: &str) -> Option<IPropertyDescription> {
    let mut raw = ptr::null_mut();
    unsafe { PSGetPropertyDescription(&key(name)?, &IPropertyDescription::IID, &mut raw) }.ok()?;
    (!raw.is_null()).then(|| unsafe { IPropertyDescription::from_raw(raw) })
}

fn value(store: &IPropertyStore, desc: &IPropertyDescription) -> Option<String> {
    let mut id = PROPERTYKEY::default();
    unsafe { desc.GetPropertyKey(&mut id) }.ok()?;
    let mut prop = unsafe { store.GetValue(&id) }.ok()?;
    let formatted = unsafe { desc.FormatForDisplay(&prop, PDFF_DEFAULT) };
    let _ = unsafe { PropVariantClear(&mut prop) };
    let text = shell_text(formatted.ok()?);
    (!text.is_empty()).then_some(text)
}

impl Panel {
    pub(super) fn load(
        path: &Path,
        background: u32,
        multiple: Option<(usize, Option<u64>)>,
    ) -> Self {
        let mut panel = Self {
            title: if path.as_os_str().is_empty() {
                tr("选择项目以查看详细信息").into()
            } else {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            },
            kind: String::new(),
            image: None,
            fields: Vec::new(),
            offset: Cell::new(0),
            wheel: Cell::new(0),
        };
        if let Some((count, bytes)) = multiple {
            panel.title = zsdesk_core::tr_format!("已选中 {} 个项目", count);
            if let Some(n) = bytes {
                panel
                    .fields
                    .push((tr("大小").into(), zsdesk_ui::chrome::format_size(n)));
            }
            return panel;
        }
        if path.as_os_str().is_empty() {
            return panel;
        }
        let Ok(meta) = fs::symlink_metadata(path) else {
            panel.kind = tr("无法读取此项目").into();
            return panel;
        };
        panel.kind = if meta.is_dir() {
            tr("文件夹").into()
        } else {
            file_type(path)
        };
        // Don't hydrate cloud placeholders or follow junctions to obtain media data.
        if meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0 {
            panel.properties(path);
            if meta.is_file() && !image_request_cancelled(path) {
                panel.image = image_decode::shell_thumbnail(path, 384, 384, background).ok();
            }
        }
        if panel.fields.is_empty() {
            if meta.is_file() {
                panel.fields.push((
                    tr("大小").into(),
                    zsdesk_ui::chrome::format_size(meta.len()),
                ));
            }
            for (title, time) in [
                ("修改时间", meta.last_write_time()),
                ("创建时间", meta.creation_time()),
            ] {
                panel
                    .fields
                    .push((tr(title).into(), crate::quick_search::details::date(time)));
            }
        }
        panel
    }

    fn properties(&mut self, path: &Path) {
        use std::os::windows::ffi::OsStrExt;
        let path16: Vec<_> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let Ok(item) = (unsafe {
            SHCreateItemFromParsingName::<_, _, IShellItem2>(PCWSTR(path16.as_ptr()), None)
        }) else {
            return;
        };
        let Ok(store) = (unsafe { item.GetPropertyStore::<IPropertyStore>(GPS_DEFAULT) }) else {
            return;
        };
        if let Some(text) = description("System.ItemTypeText").and_then(|desc| value(&store, &desc))
        {
            self.kind = text;
        }
        let list = key("System.PropList.PreviewDetails").and_then(|k| {
            unsafe { item.GetPropertyDescriptionList::<IPropertyDescriptionList>(&k) }.ok()
        });
        let count = list
            .as_ref()
            .and_then(|l| unsafe { l.GetCount() }.ok())
            .unwrap_or(0)
            .min(64);
        let registered = (0..count)
            .filter_map(|i| unsafe { list.as_ref()?.GetAt::<IPropertyDescription>(i) }.ok());
        let fallback = [
            "System.Size",
            "System.Media.Duration",
            "System.Video.FrameWidth",
            "System.Video.FrameHeight",
            "System.Video.FrameRate",
            "System.Video.EncodingBitrate",
            "System.Video.TotalBitrate",
            "System.Image.Dimensions",
            "System.DateModified",
            "System.DateCreated",
        ];
        let mut seen = std::collections::HashSet::new();
        for desc in registered.chain(fallback.into_iter().filter_map(description)) {
            let Some(name) = unsafe { desc.GetCanonicalName() }.ok().map(shell_text) else {
                continue;
            };
            if matches!(
                name.as_str(),
                "System.ItemNameDisplay"
                    | "System.FileName"
                    | "System.ItemTypeText"
                    | "System.ItemType"
            ) || !seen.insert(name)
            {
                continue;
            }
            let Some(text) = value(&store, &desc) else {
                continue;
            };
            let label = unsafe { desc.GetDisplayName() }
                .ok()
                .map(shell_text)
                .unwrap_or_default();
            if !label.is_empty() && !self.fields.iter().any(|(k, _)| k == &label) {
                self.fields.push((label, text));
            }
            if self.fields.len() >= 40 {
                break;
            }
        }
    }

    // Use the same measured layout for the scroll range and the actual paint.
    fn flow(&self, colors: PreviewColors, dpi: u32, dc: HDC, client: RECT, paint: bool) -> i32 {
        let s = |value| zsdesk_ui::chrome::scale(value, dpi);
        let mut tm = TEXTMETRICW::default();
        let _ = unsafe { GetTextMetricsW(dc, &mut tm) };
        let line = tm.tmHeight.max(s(12)) + s(3);
        let pad = s(10).min(client.right / 6);
        let width = (client.right - 2 * pad).max(1);
        let stacked = width < line * 13;
        let offset = if paint { self.offset.get() } else { 0 };
        let muted = if zsdesk_windows::theme::high_contrast() {
            colors.text
        } else if colors.dark {
            0xbebebe
        } else {
            0x616161
        };
        let text = |s: &str, x: i32, y: i32, w: i32, lines: i32, color: u32| {
            let flags = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;
            let mut bounds = RECT {
                left: x,
                top: 0,
                right: x + w,
                bottom: line,
            };
            draw_text(dc, s, &mut bounds, flags | DT_CALCRECT);
            let h = bounds.bottom.clamp(line, line * lines);
            let mut r = RECT {
                left: x,
                top: y - offset,
                right: x + w,
                bottom: y - offset + h,
            };
            if paint && r.bottom > 0 && r.top < client.bottom {
                unsafe {
                    SetTextColor(dc, COLORREF(color));
                }
                draw_text(dc, s, &mut r, flags | DT_END_ELLIPSIS);
            }
            h
        };
        let mut y = pad;
        y += text(&self.title, pad, y, width, 3, colors.text) + s(3);
        if !self.kind.is_empty() {
            y += text(&self.kind, pad, y, width, 2, muted) + s(8);
        }
        if let Some(image) = &self.image {
            let (w, h) = fit_dimensions(image.width, image.height, width as u32, s(100) as u32);
            if paint && y - offset + h as i32 > 0 && y - offset < client.bottom {
                let bitmap = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: image.width as i32,
                        biHeight: -(image.height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                unsafe {
                    SetStretchBltMode(dc, HALFTONE);
                    StretchDIBits(
                        dc,
                        pad,
                        y - offset,
                        w as i32,
                        h as i32,
                        0,
                        0,
                        image.width as i32,
                        image.height as i32,
                        Some(image.pixels.as_ptr().cast()),
                        &bitmap,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }
            }
            y += h as i32 + s(10);
        }
        for (label, val) in &self.fields {
            if stacked {
                y += text(label, pad, y, width, 2, muted);
                y += text(val, pad, y, width, 5, colors.text) + s(7);
            } else {
                let split = (width * 38 / 100).min(line * 7);
                let a = text(label, pad, y, split - s(6), 2, muted);
                let b = text(val, pad + split, y, width - split, 5, colors.text);
                y += a.max(b) + s(4);
            }
        }
        y + pad
    }

    pub(super) fn layout(&self, state: &PreviewState) {
        let hwnd = state.hwnd.get();
        let mut rect = RECT::default();
        if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() || rect.bottom <= 0 {
            return;
        }
        let dc = unsafe { GetDC(Some(hwnd)) };
        if dc.is_invalid() {
            return;
        }
        let old = unsafe { SelectObject(dc, state.font.get().into()) };
        // If the vertical scrollbar appears, measure once more at the new width.
        for _ in 0..2 {
            let total = self.flow(
                state.colors.get(),
                unsafe { GetDpiForWindow(hwnd) },
                dc,
                rect,
                false,
            );
            let info = SCROLLINFO {
                cbSize: size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
                nMin: 0,
                nMax: (total - 1).max(0),
                nPage: rect.bottom as u32,
                nPos: self.offset.get(),
                ..Default::default()
            };
            self.offset
                .set(unsafe { SetScrollInfo(hwnd, SB_VERT, &info, true) });
            let width = rect.right;
            let _ = unsafe { GetClientRect(hwnd, &mut rect) };
            if rect.right == width {
                break;
            }
        }
        unsafe {
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
        }
    }

    pub(super) fn paint(&self, state: &PreviewState, dc: HDC, client: RECT) {
        self.flow(
            state.colors.get(),
            unsafe { GetDpiForWindow(state.hwnd.get()) },
            dc,
            client,
            true,
        );
    }

    pub(super) fn scroll(&self, state: &PreviewState, msg: u32, wp: WPARAM) -> bool {
        let hwnd = state.hwnd.get();
        let mut info = SCROLLINFO {
            cbSize: size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..Default::default()
        };
        if unsafe { GetScrollInfo(hwnd, SB_VERT, &mut info) }.is_err() {
            return false;
        }
        let line = state.date_line_height();
        let page = info.nPage as i32;
        let pos = info.nPos;
        info.nPos = if msg == WM_MOUSEWHEEL {
            let delta = self.wheel.get() + i32::from((wp.0 >> 16) as i16);
            self.wheel.set(delta % 120);
            pos - delta / 120 * line * 3
        } else if msg == WM_KEYDOWN {
            match wp.0 {
                0x21 => pos - page,
                0x22 => pos + page,
                0x24 => 0,
                0x23 => info.nMax,
                0x26 => pos - line,
                0x28 => pos + line,
                _ => return false,
            }
        } else {
            match (wp.0 & 0xffff) as i32 {
                0 => pos - line,
                1 => pos + line,
                2 => pos - page,
                3 => pos + page,
                4 | 5 => info.nTrackPos,
                6 => 0,
                7 => info.nMax,
                _ => return false,
            }
        };
        info.fMask = SIF_POS;
        self.offset
            .set(unsafe { SetScrollInfo(hwnd, SB_VERT, &info, true) });
        state.invalidate();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::ensure;
    use windows::Win32::{
        Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory},
        System::Ole::{OleInitialize, OleUninitialize},
    };

    #[test]
    #[ignore = "Hidden property pane and synthetic portrait MP4 in ZSDESK_NATIVE_TEST_OUTPUT"]
    fn native_details_render_and_scroll_at_250_percent() -> Result<()> {
        let root =
            PathBuf::from(std::env::var_os("ZSDESK_NATIVE_TEST_OUTPUT").context("test root")?);
        let path = root.join("竖屏视频 1080×1920.mp4");
        ensure!(path.is_file(), "missing synthetic video");
        unsafe { OleInitialize(None) }?;
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) {
                unsafe { OleUninitialize() }
            }
        }
        let _apartment = Apartment;
        struct Owner(HWND);
        impl Drop for Owner {
            fn drop(&mut self) {
                let _ = unsafe { DestroyWindow(self.0) };
            }
        }
        let owner = Owner(unsafe {
            CreateWindowExW(
                WS_EX_NOACTIVATE,
                windows::core::w!("STATIC"),
                windows::core::w!("Details fixture"),
                WS_POPUP,
                -30000,
                -30000,
                600,
                600,
                None,
                None,
                None,
                None,
            )
        }?);
        let mut worker = QuickPreview::open_impl(
            owner.0,
            Path::new(""),
            false,
            false,
            PreviewProviderPreference::System,
            false,
            false,
            Some(RECT {
                left: 0,
                top: 0,
                right: 120,
                bottom: 150,
            }),
        )?;
        worker.update_details(&path, None);
        let state = &worker.state;
        let hwnd = worker.window();
        ensure!(!unsafe { IsWindowVisible(hwnd) }.as_bool());
        {
            let content = state.content.borrow();
            let Content::Details(panel) = &*content else {
                bail!("wrong content")
            };
            let values: Vec<_> = panel
                .fields
                .iter()
                .map(|(_, v)| v.replace([',', ' '], ""))
                .collect();
            ensure!(
                values.iter().any(|v| v.contains("1080"))
                    && values.iter().any(|v| v.contains("1920")),
                "video dimensions missing: {:?}",
                panel.fields
            );
            ensure!(panel.image.is_some(), "missing video thumbnail");
            let factory: IWICImagingFactory =
                unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }?;
            let dpi = 240;
            let mut metrics = NONCLIENTMETRICSW {
                cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
                ..Default::default()
            };
            unsafe {
                SystemParametersInfoForDpi(
                    SPI_GETNONCLIENTMETRICS.0,
                    metrics.cbSize,
                    Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
                    0,
                    dpi,
                )
            }?;
            let font = unsafe { CreateFontIndirectW(&metrics.lfMessageFont) };
            let mut heights = Vec::new();
            for width in [300, 670] {
                let height = 1800;
                let surface =
                    zsdesk_windows::gfx::Surface::new(width, height).context("surface")?;
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                };
                let dc = surface.dc;
                let old = unsafe { SelectObject(dc, font.into()) };
                unsafe {
                    FillRect(dc, &rect, state.brush.get());
                    SetBkMode(dc, TRANSPARENT);
                }
                let h = panel.flow(state.colors.get(), dpi, dc, rect, true);
                heights.push(h);
                unsafe {
                    SelectObject(dc, old);
                    let _ = GdiFlush();
                }
                let pixels = unsafe {
                    std::slice::from_raw_parts_mut(surface.bits, (width * height * 4) as usize)
                };
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel[3] = 255;
                }
                super::super::super::thumbnail_regression::png(
                    &factory,
                    &root.join(format!("details-{width}.png")),
                    width as u32,
                    height as u32,
                    pixels,
                )?;
            }
            let _ = unsafe { DeleteObject(font.into()) };
            ensure!(
                heights[0] > heights[1],
                "narrow properties did not stack: {heights:?}"
            );
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_MOUSEWHEEL,
                    Some(WPARAM(((-120i16) as u16 as usize) << 16)),
                    None,
                );
            }
            ensure!(panel.offset.get() > 0, "narrow pane cannot scroll");
            unsafe {
                SendMessageW(hwnd, WM_VSCROLL, Some(WPARAM(6)), None);
            }
            ensure!(panel.offset.get() == 0, "scroll did not return to start");
            fs::write(
                root.join("details-check.json"),
                serde_json::to_vec_pretty(&serde_json::json!({
                    "dpi":dpi,"widths":[300,670],"content_heights":heights,"fields":panel.fields,
                    "thumbnail":true,"scroll":true
                }))?,
            )?;
        }
        worker.update_details(Path::new(""), Some((3, Some(128))));
        ensure!(
            matches!(&*worker.state.content.borrow(),Content::Details(p) if p.title.contains('3') && p.fields.len()==1 && p.image.is_none())
        );
        worker.update_details(Path::new(""), None);
        ensure!(
            matches!(&*worker.state.content.borrow(),Content::Details(p) if p.fields.is_empty()&&p.image.is_none())
        );
        worker.close();
        ensure!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
        Ok(())
    }
}
