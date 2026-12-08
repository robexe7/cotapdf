//! Cross-platform native PDF printing (`Ctrl+P` / `Cmd+P`) and safe external URI opening.
//!
//! - On Windows: opens the native Win32 Print Dialog (`PrintDlgW`) and rasterizes
//!   each chosen page at crisp 300 DPI straight from `motor` into the printer DC via GDI.
//! - On macOS & Linux: prints the current PDF (saving modified bytes to a temporary file
//!   if unsaved) through CUPS (`lp`).

use std::path::Path;
use visor_core::Viewer;

/// Opens a validated external `http://`, `https://`, or `mailto:` URI in the OS default handler.
pub fn open_external_uri(uri: &str) -> Result<(), String> {
    let safe = visor_core::motor::nav::sanitize_uri(uri).ok_or_else(|| "Unsupported link scheme".to_string())?;

    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &safe])
            .spawn()
            .map_err(|e| format!("Could not open link: {e}"))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&safe)
            .spawn()
            .map_err(|e| format!("Could not open link: {e}"))?;
        return Ok(());
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&safe)
            .spawn()
            .map_err(|e| format!("Could not open link: {e}"))?;
        return Ok(());
    }
}

/// Prints the active document using the native platform printing stack.
/// Returns `Ok(Some(msg))` when a print job was submitted, `Ok(None)` if the user
/// cancelled the print dialog, or `Err(msg)` on failure.
pub fn print_document(viewer: &Viewer, doc_path: Option<&Path>, title: &str) -> Result<Option<String>, String> {
    if viewer.page_count() == 0 {
        return Err("Document has no pages".into());
    }
    #[cfg(target_os = "windows")]
    {
        let _ = doc_path;
        print_windows(viewer, title)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = title;
        print_unix(viewer, doc_path)
    }
}

#[cfg(target_os = "windows")]
fn print_windows(viewer: &Viewer, title: &str) -> Result<Option<String>, String> {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    const PD_RETURNDC: u32 = 0x0000_0100;
    const PD_NOSELECTION: u32 = 0x0000_0004;
    const PD_USEDEVMODECOPIESANDCOLLATE: u32 = 0x0004_0000;
    const PD_PAGENUMS: u32 = 0x0000_0002;
    const HORZRES: i32 = 8;
    const VERTRES: i32 = 10;
    const LOGPIXELSX: i32 = 88;
    const LOGPIXELSY: i32 = 90;
    const DIB_RGB_COLORS: u32 = 0;
    const SRCCOPY: u32 = 0x00CC_0020;
    const BI_RGB: u32 = 0;
    const HALFTONE: i32 = 4;

    #[repr(C)]
    struct PrintDlgW {
        l_struct_size: u32,
        hwnd_owner: *mut c_void,
        h_dev_mode: *mut c_void,
        h_dev_names: *mut c_void,
        h_dc: *mut c_void,
        flags: u32,
        n_from_page: u16,
        n_to_page: u16,
        n_min_page: u16,
        n_max_page: u16,
        n_copies: u16,
        h_instance: *mut c_void,
        l_cust_data: isize,
        lpfn_print_hook: *const c_void,
        lpfn_setup_hook: *const c_void,
        lp_print_template_name: *const u16,
        lp_setup_template_name: *const u16,
        h_print_template: *mut c_void,
        h_setup_template: *mut c_void,
    }

    #[repr(C)]
    struct DocInfoW {
        cb_size: i32,
        lpsz_doc_name: *const u16,
        lpsz_output: *const u16,
        lpsz_datatype: *const u16,
        fw_type: u32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn PrintDlgW(lppd: *mut PrintDlgW) -> i32;
    }

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn GetDeviceCaps(hdc: *mut c_void, index: i32) -> i32;
        fn SetStretchBltMode(hdc: *mut c_void, mode: i32) -> i32;
        fn StartDocW(hdc: *mut c_void, lpdi: *const DocInfoW) -> i32;
        fn EndDoc(hdc: *mut c_void) -> i32;
        fn AbortDoc(hdc: *mut c_void) -> i32;
        fn StartPage(hdc: *mut c_void) -> i32;
        fn EndPage(hdc: *mut c_void) -> i32;
        fn StretchDIBits(
            hdc: *mut c_void,
            x_dest: i32,
            y_dest: i32,
            dest_width: i32,
            dest_height: i32,
            x_src: i32,
            y_src: i32,
            src_width: i32,
            src_height: i32,
            lp_bits: *const c_void,
            lpbmi: *const BitmapInfoHeader,
            i_usage: u32,
            rop: u32,
        ) -> i32;
        fn DeleteDC(hdc: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }

    let total = viewer.page_count();
    let max_pg = total.min(u16::MAX as usize) as u16;
    let mut pd = PrintDlgW {
        l_struct_size: std::mem::size_of::<PrintDlgW>() as u32,
        hwnd_owner: null_mut(),
        h_dev_mode: null_mut(),
        h_dev_names: null_mut(),
        h_dc: null_mut(),
        flags: PD_RETURNDC | PD_NOSELECTION | PD_USEDEVMODECOPIESANDCOLLATE,
        n_from_page: 1,
        n_to_page: max_pg,
        n_min_page: 1,
        n_max_page: max_pg,
        n_copies: 1,
        h_instance: null_mut(),
        l_cust_data: 0,
        lpfn_print_hook: null(),
        lpfn_setup_hook: null(),
        lp_print_template_name: null(),
        lp_setup_template_name: null(),
        h_print_template: null_mut(),
        h_setup_template: null_mut(),
    };

    // SAFETY: `pd` is properly sized and initialized according to Win32 PrintDlgW spec.
    let ok = unsafe { PrintDlgW(&mut pd) };
    // Always release devmode/devnames handles returned by PrintDlgW.
    unsafe {
        if !pd.h_dev_mode.is_null() {
            GlobalFree(pd.h_dev_mode);
        }
        if !pd.h_dev_names.is_null() {
            GlobalFree(pd.h_dev_names);
        }
    }
    if ok == 0 {
        if !pd.h_dc.is_null() {
            unsafe { DeleteDC(pd.h_dc) };
        }
        return Ok(None);
    }
    let hdc = pd.h_dc;
    if hdc.is_null() {
        return Err("Printer device context unavailable".into());
    }

    let (first, last) = if (pd.flags & PD_PAGENUMS) != 0 {
        let a = (pd.n_from_page.max(1) as usize - 1).min(total - 1);
        let b = (pd.n_to_page.max(1) as usize - 1).min(total - 1);
        (a.min(b), a.max(b))
    } else {
        (0, total - 1)
    };
    let copies = pd.n_copies.max(1) as usize;

    let mut wide_name: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    if wide_name.len() == 1 {
        wide_name = "Cota PDF\0".encode_utf16().collect();
    }
    let doc_info = DocInfoW {
        cb_size: std::mem::size_of::<DocInfoW>() as i32,
        lpsz_doc_name: wide_name.as_ptr(),
        lpsz_output: null(),
        lpsz_datatype: null(),
        fw_type: 0,
    };

    // SAFETY: `hdc` is a valid printer DC returned by `PrintDlgW`.
    unsafe {
        let page_w = GetDeviceCaps(hdc, HORZRES).max(1);
        let page_h = GetDeviceCaps(hdc, VERTRES).max(1);
        let dpi_x = GetDeviceCaps(hdc, LOGPIXELSX).clamp(72, 600) as f64;
        let dpi_y = GetDeviceCaps(hdc, LOGPIXELSY).clamp(72, 600) as f64;
        let render_dpi = dpi_x.min(dpi_y).min(300.0);

        SetStretchBltMode(hdc, HALFTONE);
        if StartDocW(hdc, &doc_info) <= 0 {
            DeleteDC(hdc);
            return Err("Could not start print job".into());
        }

        let mut printed = 0usize;
        for _copy in 0..copies {
            for p in first..=last {
                let Some((pw, ph, rgba)) = viewer.render_page_rgba(p, render_dpi) else {
                    continue;
                };
                if StartPage(hdc) <= 0 {
                    AbortDoc(hdc);
                    DeleteDC(hdc);
                    return Err("Printer rejected page".into());
                }
                // Convert RGBA to BGRA (top-down DIB via negative biHeight).
                let mut bgra = vec![0u8; rgba.len()];
                for (src, dst) in rgba.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                }
                let bmi = BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: pw as i32,
                    bi_height: -(ph as i32),
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: BI_RGB,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                };
                // Fit page cleanly inside the printable area while preserving aspect ratio.
                let scale = (page_w as f64 / pw as f64).min(page_h as f64 / ph as f64);
                let dw = (pw as f64 * scale).round().max(1.0) as i32;
                let dh = (ph as f64 * scale).round().max(1.0) as i32;
                let dx = (page_w - dw) / 2;
                let dy = (page_h - dh) / 2;
                StretchDIBits(
                    hdc,
                    dx,
                    dy,
                    dw,
                    dh,
                    0,
                    0,
                    pw as i32,
                    ph as i32,
                    bgra.as_ptr() as *const c_void,
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
                EndPage(hdc);
                printed += 1;
            }
        }
        EndDoc(hdc);
        DeleteDC(hdc);
        Ok(Some(format!("{printed}")))
    }
}

#[cfg(not(target_os = "windows"))]
fn print_unix(viewer: &Viewer, doc_path: Option<&Path>) -> Result<Option<String>, String> {
    let mut temp_file: Option<std::path::PathBuf> = None;
    let target = if viewer.is_dirty() || doc_path.is_none() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("cotapdf_print_{nanos}.pdf"));
        let (_, bytes, _) = viewer.save_snapshot();
        std::fs::write(&tmp, bytes).map_err(|e| format!("Could not prepare PDF for printing: {e}"))?;
        temp_file = Some(tmp.clone());
        tmp
    } else {
        doc_path.unwrap().to_path_buf()
    };

    let out = std::process::Command::new("lp").arg(&target).output();
    if let Some(tmp) = temp_file {
        // Give CUPS a brief moment if needed; `lp` spools immediately before exiting.
        let _ = std::fs::remove_file(tmp);
    }
    match out {
        Ok(o) if o.status.success() => Ok(Some(format!("{}", viewer.page_count()))),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            Err(if err.is_empty() {
                "No default printer configured".into()
            } else {
                err
            })
        }
        Err(e) => Err(format!("Could not invoke lp: {e}")),
    }
}
