//! Direct2D + DirectWrite high-DPI layered renderer for CapsWriter-Island.

use crate::audio_meter::BAR_COUNT;
use crate::theme::{rgba, with_alpha, IslandTheme};
use std::f32::consts::PI;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use windows::core::{w, Result};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_GRADIENT_STOP, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush, ID2D1StrokeStyle,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_SMALL,
    D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT, D2D1_GAMMA_2_2,
    D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_REGULAR,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
    DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub const CANVAS_W: f32 = 468.0;
pub const CANVAS_H: f32 = 440.0;
pub const PILL_EDGE_PAD: f32 = 14.0;
pub const CARD_GAP: f32 = 8.0;
pub const MAX_VISIBLE_HISTORY: usize = 7;
pub const RESULT_BODY_MAX_H: f32 = 132.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandState {
    Idle,
    Recording,
    Transcribing,
    Result,
    Warning,
    Busy,
    Notice,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HistoryItem {
    pub text: String,
    pub timestamp: String,
    #[serde(default)]
    #[allow(dead_code)]
    pub latency: f32,
    #[serde(default)]
    pub refined: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn cx(&self) -> f32 {
        self.x + self.w * 0.5
    }

    pub fn cy(&self) -> f32 {
        self.y + self.h * 0.5
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        !self.is_empty() && px >= self.x && px <= self.right() && py >= self.y && py <= self.bottom()
    }

    pub fn adjusted(&self, dx1: f32, dy1: f32, dx2: f32, dy2: f32) -> Self {
        Self {
            x: self.x + dx1,
            y: self.y + dy1,
            w: (self.w - dx1 + dx2).max(0.0),
            h: (self.h - dy1 + dy2).max(0.0),
        }
    }

    pub fn to_d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.w,
            bottom: self.y + self.h,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HitRects {
    pub pill: RectF,
    pub card: RectF,
    pub copy_btn: RectF,
    pub close_btn: RectF,
    pub clear_btn: RectF,
    pub history_rows: Vec<(usize, RectF)>,
}

pub struct RenderSnapshot<'a> {
    pub theme: IslandTheme,
    pub state: IslandState,
    pub log_connected: bool,
    pub hotkey_label: &'a str,
    pub warning_text: &'a str,
    pub busy_text: &'a str,
    pub notice_text: &'a str,
    pub result_text: &'a str,
    pub result_latency: f32,
    pub result_refined: bool,
    pub result_duration_sec: f32,
    pub result_remaining_sec: f32,
    pub result_scroll: f32,
    pub result_max_scroll: f32,
    pub history: &'a [HistoryItem],
    pub history_open: bool,
    pub history_scroll: usize,
    pub cur_pill_w: f32,
    pub cur_pill_h: f32,
    pub cur_opacity: f32,
    pub cur_card_prog: f32,
    pub cur_card_w: f32,
    pub cur_card_h: f32,
    pub expand_upward: bool,
    pub pulse_phase: f32,
    pub spin_angle: f32,
    pub rec_elapsed_sec: u32,
    pub dots_phase: usize,
    pub bars: [f32; BAR_COUNT],
    pub hover_x: f32,
    pub hover_y: f32,
    pub hovering_surface: bool,
    pub copied_active: bool,
    pub copied_history_idx: Option<usize>,
}

pub struct D2DRenderer {
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    stroke_round: ID2D1StrokeStyle,

    fmt_pill: IDWriteTextFormat,
    fmt_pill_center: IDWriteTextFormat,
    fmt_badge: IDWriteTextFormat,
    fmt_timer: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_body_scroll: IDWriteTextFormat,
    fmt_row: IDWriteTextFormat,
    fmt_meta: IDWriteTextFormat,
    fmt_meta_center: IDWriteTextFormat,
    fmt_badge_right: IDWriteTextFormat,

    mem_dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    dib_bits: *mut u8,
    phys_w: i32,
    phys_h: i32,
    dpi: f32,
}

impl D2DRenderer {
    pub fn new(dpi: f32) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let rt = create_dc_render_target(&d2d_factory, dpi)?;
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let stroke_round = d2d_factory.CreateStrokeStyle(&stroke_props, None)?;

            let fmt_pill = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                12.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_pill_center = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                12.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_badge = make_format(
                &dwrite_factory,
                w!("Segoe UI"),
                10.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_badge_right = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                10.5,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_TRAILING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_timer = make_format(
                &dwrite_factory,
                w!("Cascadia Mono"),
                12.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_body = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                13.2,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                true,
                true,
            )?;
            let fmt_body_scroll = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                13.2,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                true,
                false,
            )?;
            let fmt_row = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                12.0,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                true,
            )?;
            let fmt_meta = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                10.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;
            let fmt_meta_center = make_format(
                &dwrite_factory,
                w!("Microsoft YaHei UI"),
                10.5,
                DWRITE_FONT_WEIGHT_REGULAR,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                false,
            )?;

            let (mem_dc, bitmap, old_obj, dib_bits, phys_w, phys_h) = create_dib_surface(dpi)?;

            Ok(Self {
                d2d_factory,
                dwrite_factory,
                rt,
                stroke_round,
                fmt_pill,
                fmt_pill_center,
                fmt_badge,
                fmt_badge_right,
                fmt_timer,
                fmt_body,
                fmt_body_scroll,
                fmt_row,
                fmt_meta,
                fmt_meta_center,
                mem_dc,
                bitmap,
                old_obj,
                dib_bits,
                phys_w,
                phys_h,
                dpi,
            })
        }
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi / 96.0
    }

    pub fn phys_size(&self) -> (i32, i32) {
        (self.phys_w, self.phys_h)
    }

    pub fn set_dpi(&mut self, new_dpi: f32) -> Result<()> {
        if (new_dpi - self.dpi).abs() < 0.5 {
            return Ok(());
        }
        self.dpi = new_dpi;
        self.recreate_render_target()
    }

    /// Recreate Direct2D factory, render target, and GDI DIB surface after GPU driver
    /// updates, TDR resets, DWM restarts, or display topology changes (`D2DERR_RECREATE_TARGET`).
    pub fn recreate_render_target(&mut self) -> Result<()> {
        unsafe {
            let factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            };
            let stroke = factory.CreateStrokeStyle(&stroke_props, None)?;
            let new_rt = create_dc_render_target(&factory, self.dpi)?;
            let (mem_dc, bitmap, old_obj, dib_bits, phys_w, phys_h) =
                create_dib_surface(self.dpi)?;

            self.destroy_dib();
            self.d2d_factory = factory;
            self.stroke_round = stroke;
            self.rt = new_rt;
            self.mem_dc = mem_dc;
            self.bitmap = bitmap;
            self.old_obj = old_obj;
            self.dib_bits = dib_bits;
            self.phys_w = phys_w;
            self.phys_h = phys_h;
        }
        Ok(())
    }

    pub fn measure_pill_text(&self, text: &str) -> f32 {
        self.measure_text_size(text, &self.fmt_pill, 600.0, 40.0).0
    }

    pub fn measure_body_single_line(&self, text: &str) -> f32 {
        self.measure_text_size(text, &self.fmt_row, 2000.0, 40.0).0 * 1.1
    }

    pub fn measure_body_wrapped_height(&self, text: &str, max_w: f32) -> f32 {
        self.measure_text_size(text, &self.fmt_body_scroll, max_w, 3000.0)
            .1
    }

    fn measure_text_size(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        max_w: f32,
        max_h: f32,
    ) -> (f32, f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            if let Ok(layout) = self
                .dwrite_factory
                .CreateTextLayout(&wide, fmt, max_w, max_h)
            {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut metrics).is_ok() {
                    return (metrics.widthIncludingTrailingWhitespace, metrics.height);
                }
            }
        }
        (text.chars().count() as f32 * 10.0, 22.0)
    }

    pub fn render_and_present(
        &mut self,
        hwnd: HWND,
        win_x: i32,
        win_y: i32,
        snap: &RenderSnapshot<'_>,
    ) -> (HitRects, bool) {
        let (mut hits, draw_ok) = self.render_to_surface_checked(snap);
        if !draw_ok {
            return (hits, false);
        }
        if self.present_dib(hwnd, win_x, win_y).is_ok() {
            return (hits, true);
        }
        // Retry once with a fresh D2D/GDI surface if DWM/driver reset invalidated our surface
        if self.recreate_render_target().is_ok() {
            let (retry_hits, retry_ok) = self.render_to_surface_checked(snap);
            hits = retry_hits;
            if retry_ok && self.present_dib(hwnd, win_x, win_y).is_ok() {
                return (hits, true);
            }
        }
        (hits, false)
    }

    fn present_dib(&self, hwnd: HWND, win_x: i32, win_y: i32) -> Result<()> {
        unsafe {
            let pt_dst = POINT { x: win_x, y: win_y };
            let size = SIZE {
                cx: self.phys_w,
                cy: self.phys_h,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(
                hwnd,
                HDC::default(),
                Some(&pt_dst),
                Some(&size),
                self.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    pub fn render_to_surface(&mut self, snap: &RenderSnapshot<'_>) -> HitRects {
        self.render_to_surface_checked(snap).0
    }

    fn render_to_surface_checked(&mut self, snap: &RenderSnapshot<'_>) -> (HitRects, bool) {
        match self.draw_frame_once(snap) {
            Ok(hits) => (hits, true),
            Err(_) => {
                // Direct2D device loss (D2DERR_RECREATE_TARGET) after GPU driver reload / TDR / DWM reset
                if self.recreate_render_target().is_ok() {
                    match self.draw_frame_once(snap) {
                        Ok(hits) => (hits, true),
                        Err(_) => (HitRects::default(), false),
                    }
                } else {
                    (HitRects::default(), false)
                }
            }
        }
    }

    fn draw_frame_once(&self, snap: &RenderSnapshot<'_>) -> Result<HitRects> {
        let mut hits = HitRects::default();

        unsafe {
            let byte_len = (self.phys_w as usize) * (self.phys_h as usize) * 4;
            if !self.dib_bits.is_null() {
                std::ptr::write_bytes(self.dib_bits, 0, byte_len);
            }

            if snap.cur_opacity <= 0.015 {
                return Ok(hits);
            }

            let bind_rect = RECT {
                left: 0,
                top: 0,
                right: self.phys_w,
                bottom: self.phys_h,
            };
            self.rt.BindDC(self.mem_dc, &bind_rect)?;

            self.rt.BeginDraw();
            self.rt.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));

            let (pill_rect, card_rect) = compute_rects(snap);
            hits.pill = pill_rect;
            if snap.cur_card_prog > 0.04 {
                hits.card = card_rect;
            }

            // 1. Draw attached result card or history drawer
            if snap.cur_card_prog > 0.03 {
                let card_alpha = snap.cur_opacity * snap.cur_card_prog;
                if snap.history_open {
                    self.paint_history_drawer(snap, card_rect, card_alpha, &mut hits);
                } else if !snap.result_text.is_empty() {
                    self.paint_result_card(snap, card_rect, card_alpha, &mut hits);
                }
            }

            // 2. Draw main Dynamic Island capsule pill
            self.paint_pill(snap, pill_rect, snap.cur_opacity);

            self.rt.EndDraw(None, None)?;
        }

        Ok(hits)
    }

    /// Save the current premultiplied BGRA surface composited over a solid RGB backdrop as BMP (for visual QC).
    pub fn save_preview_bmp(&self, path: &Path, bg_r: u8, bg_g: u8, bg_b: u8, crop_h_dip: f32) {
        if self.dib_bits.is_null() {
            return;
        }
        let w = self.phys_w as usize;
        let h = ((crop_h_dip * self.dpi_scale()).round() as usize).min(self.phys_h as usize);
        let row_bytes = w * 3;
        let pad = (4 - (row_bytes % 4)) % 4;
        let stride = row_bytes + pad;
        let pixel_bytes = stride * h;
        let file_size = 54 + pixel_bytes;

        let mut buf = Vec::with_capacity(file_size);
        // BMP file header (14 bytes)
        buf.extend_from_slice(b"BM");
        buf.extend_from_slice(&(file_size as u32).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&54u32.to_le_bytes());
        // DIB BITMAPINFOHEADER (40 bytes)
        buf.extend_from_slice(&40u32.to_le_bytes());
        buf.extend_from_slice(&(w as i32).to_le_bytes());
        buf.extend_from_slice(&(h as i32).to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes());
        buf.extend_from_slice(&24u16.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&(pixel_bytes as u32).to_le_bytes());
        buf.extend_from_slice(&2835i32.to_le_bytes());
        buf.extend_from_slice(&2835i32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());

        unsafe {
            let src = std::slice::from_raw_parts(self.dib_bits, w * (self.phys_h as usize) * 4);
            // BMP bottom-up rows
            for y in (0..h).rev() {
                for x in 0..w {
                    let idx = (y * w + x) * 4;
                    let pb = src[idx] as f32;
                    let pg = src[idx + 1] as f32;
                    let pr = src[idx + 2] as f32;
                    let a = src[idx + 3] as f32 / 255.0;
                    let inv = 1.0 - a;
                    let b = (pb + bg_b as f32 * inv).clamp(0.0, 255.0) as u8;
                    let g = (pg + bg_g as f32 * inv).clamp(0.0, 255.0) as u8;
                    let r = (pr + bg_r as f32 * inv).clamp(0.0, 255.0) as u8;
                    buf.push(b);
                    buf.push(g);
                    buf.push(r);
                }
                for _ in 0..pad {
                    buf.push(0);
                }
            }
        }

        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = File::create(path) {
            let _ = f.write_all(&buf);
        }
    }

    unsafe fn brush(&self, color: D2D1_COLOR_F, opacity: f32) -> Option<ID2D1SolidColorBrush> {
        self.rt
            .CreateSolidColorBrush(&with_alpha(color, opacity), None)
            .ok()
    }

    unsafe fn draw_soft_shadow(
        &self,
        rect: RectF,
        radius: f32,
        base_color: D2D1_COLOR_F,
        is_glow: bool,
        opacity: f32,
    ) {
        let steps = 7;
        for i in (1..=steps).rev() {
            let t = i as f32 / steps as f32;
            let spread = t * if is_glow { 9.0 } else { 8.5 };
            let y_shift = if is_glow { 0.0 } else { t * 2.8 };
            let factor = (1.0 - t).powf(1.85) * if is_glow { 0.34 } else { 0.20 };
            let c = with_alpha(base_color, factor * opacity);
            if c.a <= 0.002 {
                continue;
            }
            if let Ok(b) = self.rt.CreateSolidColorBrush(&c, None) {
                let r = rect.adjusted(-spread, -spread + y_shift, spread, spread + y_shift);
                let rr = D2D1_ROUNDED_RECT {
                    rect: r.to_d2d(),
                    radiusX: radius + spread * 0.65,
                    radiusY: radius + spread * 0.65,
                };
                self.rt.FillRoundedRectangle(&rr, &b);
            }
        }
    }

    unsafe fn draw_text(
        &self,
        text: &str,
        fmt: &IDWriteTextFormat,
        rect: RectF,
        color: D2D1_COLOR_F,
        opacity: f32,
    ) {
        let Some(brush) = self.brush(color, opacity) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        self.rt.DrawText(
            &wide,
            fmt,
            &rect.to_d2d(),
            &brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    unsafe fn draw_checkmark(&self, cx: f32, cy: f32, color: D2D1_COLOR_F, opacity: f32) {
        if let Some(bg) = self.brush(color, 0.18 * opacity) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: 8.0,
                    radiusY: 8.0,
                },
                &bg,
            );
        }
        if let (Ok(geo), Some(pen)) = (
            self.d2d_factory.CreatePathGeometry(),
            self.brush(color, opacity),
        ) {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(
                    D2D_POINT_2F {
                        x: cx - 3.4,
                        y: cy + 0.3,
                    },
                    D2D1_FIGURE_BEGIN_HOLLOW,
                );
                sink.AddLine(D2D_POINT_2F {
                    x: cx - 0.9,
                    y: cy + 2.8,
                });
                sink.AddLine(D2D_POINT_2F {
                    x: cx + 3.8,
                    y: cy - 2.5,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = sink.Close();
                self.rt.DrawGeometry(&geo, &pen, 1.9, &self.stroke_round);
            }
        }
    }

    unsafe fn draw_spinner(
        &self,
        cx: f32,
        cy: f32,
        r: f32,
        angle_deg: f32,
        theme: IslandTheme,
        opacity: f32,
    ) {
        if let Some(track) = self.brush(theme.badge_bg, opacity) {
            self.rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                &track,
                2.2,
                None,
            );
        }

        let start_rad = angle_deg * PI / 180.0;
        let end_rad = (angle_deg + 115.0) * PI / 180.0;
        let p0 = D2D_POINT_2F {
            x: cx + r * start_rad.cos(),
            y: cy + r * start_rad.sin(),
        };
        let p1 = D2D_POINT_2F {
            x: cx + r * end_rad.cos(),
            y: cy + r * end_rad.sin(),
        };

        if let (Ok(geo), Some(arc_brush)) = (
            self.d2d_factory.CreatePathGeometry(),
            self.brush(theme.accent_transcribing, opacity),
        ) {
            if let Ok(sink) = geo.Open() {
                sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p1,
                    size: D2D_SIZE_F {
                        width: r,
                        height: r,
                    },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
                let _ = sink.Close();
                self.rt
                    .DrawGeometry(&geo, &arc_brush, 2.3, &self.stroke_round);
            }
        }
    }

    unsafe fn paint_pill(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let radius = rect.h * 0.5;
        let theme = snap.theme;

        let (glow_color, is_glow, border_color) = match snap.state {
            IslandState::Recording => {
                let pulse = 0.72 + 0.28 * snap.pulse_phase.sin();
                (
                    with_alpha(theme.accent_recording_glow, pulse),
                    true,
                    D2D1_COLOR_F {
                        a: (120.0 + 60.0 * pulse) / 255.0,
                        ..theme.accent_recording
                    },
                )
            }
            IslandState::Transcribing | IslandState::Busy => (
                theme.accent_transcribing_glow,
                true,
                D2D1_COLOR_F {
                    a: 135.0 / 255.0,
                    ..theme.accent_transcribing
                },
            ),
            IslandState::Warning => (
                theme.shadow,
                false,
                D2D1_COLOR_F {
                    a: 155.0 / 255.0,
                    ..theme.accent_warning
                },
            ),
            IslandState::Result | IslandState::Notice => (
                theme.shadow,
                false,
                D2D1_COLOR_F {
                    a: 115.0 / 255.0,
                    ..theme.accent_success
                },
            ),
            IslandState::Idle => (theme.shadow, false, theme.pill_border),
        };

        self.draw_soft_shadow(rect, radius, glow_color, is_glow, opacity);

        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(bg) = self.brush(theme.pill_bg, opacity) {
            self.rt.FillRoundedRectangle(&rr, &bg);
        }
        if let Some(bd) = self.brush(border_color, opacity) {
            self.rt.DrawRoundedRectangle(&rr, &bd, 1.1, None);
        }

        // Clip interior to pill bounds
        self.rt.PushAxisAlignedClip(
            &rect.adjusted(2.0, 2.0, -2.0, -2.0).to_d2d(),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        match snap.state {
            IslandState::Recording => self.paint_pill_recording(snap, rect, opacity),
            IslandState::Transcribing => self.paint_pill_transcribing(snap, rect, opacity),
            IslandState::Busy => self.paint_pill_busy(snap, rect, opacity),
            IslandState::Result => self.paint_pill_result(snap, rect, opacity),
            IslandState::Notice => self.paint_pill_notice(snap, rect, opacity),
            IslandState::Warning => self.paint_pill_warning(snap, rect, opacity),
            IslandState::Idle => {
                if snap.history_open {
                    let title = format!("识别历史 ({})", snap.history.len());
                    self.draw_text(
                        &title,
                        &self.fmt_pill_center,
                        rect,
                        theme.text_primary,
                        opacity,
                    );
                } else {
                    self.paint_pill_idle(snap, rect, opacity);
                }
            }
        }

        self.rt.PopAxisAlignedClip();
    }

    unsafe fn paint_pill_idle(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let label = format_idle_label(snap.hotkey_label, snap.history.len());
        let text_w = self.measure_pill_text(&label);
        let dot_r = 3.5;
        let content_w = dot_r * 2.0 + 8.0 + text_w;
        let start_x = rect.cx() - content_w * 0.5;
        let dot_x = start_x + dot_r;
        let dot_y = rect.cy();

        let dot_color = if snap.log_connected {
            snap.theme.accent_idle
        } else {
            snap.theme.accent_warning
        };

        if let Some(halo) = self.brush(dot_color, 0.22 * opacity) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: dot_y },
                    radiusX: dot_r + 2.3,
                    radiusY: dot_r + 2.3,
                },
                &halo,
            );
        }
        if let Some(dot) = self.brush(dot_color, opacity) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: dot_y },
                    radiusX: dot_r,
                    radiusY: dot_r,
                },
                &dot,
            );
        }

        self.draw_text(
            &label,
            &self.fmt_pill,
            RectF::new(dot_x + dot_r + 8.0, rect.y, text_w + 8.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_pill_recording(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let cy = rect.cy();
        let pulse = 0.5 + 0.5 * snap.pulse_phase.sin();
        let dot_x = rect.x + 21.0;

        if let Some(halo) = self.brush(
            snap.theme.accent_recording,
            ((45.0 + 65.0 * pulse) / 255.0) * opacity,
        ) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: cy },
                    radiusX: 6.0 + 3.2 * pulse,
                    radiusY: 6.0 + 3.2 * pulse,
                },
                &halo,
            );
        }
        if let Some(dot) = self.brush(snap.theme.accent_recording, opacity) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: dot_x, y: cy },
                    radiusX: 4.6,
                    radiusY: 4.6,
                },
                &dot,
            );
        }

        // 9-bar live waveform equalizer with vertical coral gradient
        let bar_w = 3.0f32;
        let bar_gap = 3.4f32;
        let total_wave_w = BAR_COUNT as f32 * bar_w + (BAR_COUNT - 1) as f32 * bar_gap;
        let wave_x0 = rect.x + 39.0;
        let max_bar_h = rect.h - 15.0;

        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: with_alpha(rgba(255, 118, 108, 255), opacity),
            },
            D2D1_GRADIENT_STOP {
                position: 0.5,
                color: with_alpha(snap.theme.accent_recording, opacity),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: with_alpha(rgba(255, 118, 108, 255), opacity),
            },
        ];

        let grad_brush = self
            .rt
            .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, Default::default())
            .ok()
            .and_then(|col| {
                self.rt
                    .CreateLinearGradientBrush(
                        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                            startPoint: D2D_POINT_2F {
                                x: wave_x0,
                                y: cy - max_bar_h * 0.5,
                            },
                            endPoint: D2D_POINT_2F {
                                x: wave_x0,
                                y: cy + max_bar_h * 0.5,
                            },
                        },
                        None,
                        &col,
                    )
                    .ok()
            });

        let fallback_brush = self.brush(snap.theme.accent_recording, opacity);

        for (i, &lvl) in snap.bars.iter().enumerate() {
            let bh = (lvl * max_bar_h).max(4.0);
            let bx = wave_x0 + i as f32 * (bar_w + bar_gap);
            let by = cy - bh * 0.5;
            let rr = D2D1_ROUNDED_RECT {
                rect: RectF::new(bx, by, bar_w, bh).to_d2d(),
                radiusX: bar_w * 0.5,
                radiusY: bar_w * 0.5,
            };
            if let Some(ref gb) = grad_brush {
                self.rt.FillRoundedRectangle(&rr, gb);
            } else if let Some(ref fb) = fallback_brush {
                self.rt.FillRoundedRectangle(&rr, fb);
            }
        }

        // Elapsed MM:SS timer
        let timer_str = format!(
            "{:02}:{:02}",
            snap.rec_elapsed_sec / 60,
            snap.rec_elapsed_sec % 60
        );
        let timer_x = wave_x0 + total_wave_w + 13.0;
        self.draw_text(
            &timer_str,
            &self.fmt_timer,
            RectF::new(timer_x, rect.y, 48.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );

        // Right hotkey badge
        if !snap.hotkey_label.is_empty() {
            let badge_w = (snap.hotkey_label.len() as f32 * 7.5 + 12.0).clamp(28.0, 46.0);
            let badge_h = 20.0;
            let badge_rect =
                RectF::new(rect.right() - badge_w - 11.0, cy - badge_h * 0.5, badge_w, badge_h);
            if let Some(bg) = self.brush(snap.theme.badge_bg, opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: badge_rect.to_d2d(),
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &bg,
                );
            }
            self.draw_text(
                snap.hotkey_label,
                &self.fmt_badge,
                badge_rect,
                snap.theme.badge_text,
                opacity,
            );
        }
    }

    unsafe fn paint_pill_transcribing(
        &self,
        snap: &RenderSnapshot<'_>,
        rect: RectF,
        opacity: f32,
    ) {
        let dots = match snap.dots_phase % 3 {
            0 => ".",
            1 => "..",
            _ => "...",
        };
        let label = format!("识别中{dots}");
        let fixed_w = self.measure_pill_text("识别中...");
        let r = 6.8;
        let content_w = r * 2.0 + 10.0 + fixed_w;
        let cx = rect.cx() - content_w * 0.5 + r;
        let cy = rect.cy();

        self.draw_spinner(cx, cy, r, snap.spin_angle, snap.theme, opacity);
        self.draw_text(
            &label,
            &self.fmt_pill,
            RectF::new(cx + r + 10.0, rect.y, fixed_w + 10.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_pill_busy(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let label = if snap.busy_text.is_empty() {
            "处理中..."
        } else {
            snap.busy_text
        };
        let text_w = self.measure_pill_text(label);
        let r = 6.8;
        let content_w = r * 2.0 + 10.0 + text_w;
        let cx = rect.cx() - content_w * 0.5 + r;
        let cy = rect.cy();

        self.draw_spinner(cx, cy, r, snap.spin_angle, snap.theme, opacity);
        self.draw_text(
            label,
            &self.fmt_pill,
            RectF::new(cx + r + 10.0, rect.y, text_w + 10.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_pill_result(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let title = format_result_pill_title(snap.result_refined, snap.result_latency);
        let text_w = self.measure_pill_text(&title);
        let r = 8.0;
        let content_w = r * 2.0 + 8.0 + text_w;
        let cx = rect.cx() - content_w * 0.5 + r;
        let cy = rect.cy();

        self.draw_checkmark(cx, cy, snap.theme.accent_success, opacity);
        self.draw_text(
            &title,
            &self.fmt_pill,
            RectF::new(cx + r + 8.0, rect.y, text_w + 8.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_pill_notice(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let title = snap.notice_text;
        let text_w = self.measure_pill_text(title);
        let r = 8.0;
        let content_w = r * 2.0 + 8.0 + text_w;
        let cx = rect.cx() - content_w * 0.5 + r;
        let cy = rect.cy();

        self.draw_checkmark(cx, cy, snap.theme.accent_success, opacity);
        self.draw_text(
            title,
            &self.fmt_pill,
            RectF::new(cx + r + 8.0, rect.y, text_w + 8.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_pill_warning(&self, snap: &RenderSnapshot<'_>, rect: RectF, opacity: f32) {
        let text_w = self.measure_pill_text(snap.warning_text);
        let r = 4.4;
        let content_w = r * 2.0 + 10.0 + text_w;
        let cx = rect.cx() - content_w * 0.5 + r;
        let cy = rect.cy();

        if let Some(dot) = self.brush(snap.theme.accent_warning, opacity) {
            self.rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: r,
                    radiusY: r,
                },
                &dot,
            );
        }
        self.draw_text(
            snap.warning_text,
            &self.fmt_pill,
            RectF::new(cx + r + 10.0, rect.y, text_w + 8.0, rect.h),
            snap.theme.text_primary,
            opacity,
        );
    }

    unsafe fn paint_result_card(
        &self,
        snap: &RenderSnapshot<'_>,
        rect: RectF,
        opacity: f32,
        hits: &mut HitRects,
    ) {
        let radius = 16.0;
        let theme = snap.theme;
        self.draw_soft_shadow(rect, radius, theme.shadow, false, opacity);

        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(bg) = self.brush(theme.card_bg, opacity) {
            self.rt.FillRoundedRectangle(&rr, &bg);
        }
        if let Some(bd) = self.brush(theme.card_border, opacity) {
            self.rt.DrawRoundedRectangle(&rr, &bd, 1.0, None);
        }

        self.rt.PushAxisAlignedClip(
            &rect.adjusted(1.0, 1.0, -1.0, -1.0).to_d2d(),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        let pad_x = 18.0;
        let scrollable = snap.result_max_scroll > 1.0;
        let scroll_bar_reserve = if scrollable { 10.0 } else { 0.0 };
        let body_rect = RectF::new(
            rect.x + pad_x,
            rect.y + 14.0,
            rect.w - pad_x * 2.0 - scroll_bar_reserve,
            (rect.h - 54.0).max(20.0),
        );

        if scrollable {
            let wide: Vec<u16> = snap.result_text.encode_utf16().collect();
            if let (Ok(layout), Some(brush)) = (
                self.dwrite_factory.CreateTextLayout(
                    &wide,
                    &self.fmt_body_scroll,
                    body_rect.w,
                    3000.0,
                ),
                self.brush(theme.text_primary, opacity),
            ) {
                self.rt.PushAxisAlignedClip(
                    &body_rect.to_d2d(),
                    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                );
                self.rt.DrawTextLayout(
                    D2D_POINT_2F {
                        x: body_rect.x,
                        y: body_rect.y - snap.result_scroll,
                    },
                    &layout,
                    &brush,
                    D2D1_DRAW_TEXT_OPTIONS_CLIP,
                );
                self.rt.PopAxisAlignedClip();
            }

            // Sleek minimal vertical scrollbar thumb on the right edge
            let track_x = rect.right() - 10.0;
            let track_y = body_rect.y + 2.0;
            let track_h = (body_rect.h - 4.0).max(24.0);
            let total_h = body_rect.h + snap.result_max_scroll;
            let thumb_h = (track_h * (body_rect.h / total_h)).clamp(22.0, track_h);
            let ratio = (snap.result_scroll / snap.result_max_scroll).clamp(0.0, 1.0);
            let thumb_y = track_y + (track_h - thumb_h) * ratio;

            if let Some(track_b) = self.brush(theme.divider, 0.55 * opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: RectF::new(track_x, track_y, 3.0, track_h).to_d2d(),
                        radiusX: 1.5,
                        radiusY: 1.5,
                    },
                    &track_b,
                );
            }
            if let Some(thumb_b) = self.brush(theme.text_muted, 0.72 * opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: RectF::new(track_x, thumb_y, 3.0, thumb_h).to_d2d(),
                        radiusX: 1.5,
                        radiusY: 1.5,
                    },
                    &thumb_b,
                );
            }
        } else {
            self.draw_text(
                snap.result_text,
                &self.fmt_body,
                body_rect,
                theme.text_primary,
                opacity,
            );
        }

        let footer_y = rect.bottom() - 36.0;
        if let Some(div) = self.brush(theme.divider, opacity) {
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: rect.x + 14.0,
                    y: footer_y,
                },
                D2D_POINT_2F {
                    x: rect.right() - 14.0,
                    y: footer_y,
                },
                &div,
                1.0,
                None,
            );
        }

        let char_count = snap.result_text.chars().count();
        let mut meta = format!("{char_count} 字");
        if snap.result_latency > 0.0 {
            meta.push_str(&format!(" · {:.2}s", snap.result_latency));
        }
        if snap.hovering_surface && snap.result_duration_sec > 0.0 {
            meta.push_str(" · 已暂停");
        } else if scrollable {
            meta.push_str(" · 滚轮翻看");
        }
        self.draw_text(
            &meta,
            &self.fmt_meta,
            RectF::new(rect.x + 16.0, footer_y + 2.0, rect.w - 135.0, 30.0),
            theme.text_muted,
            opacity,
        );

        // Close button (×)
        let close_rect = RectF::new(rect.right() - 34.0, footer_y + 6.0, 22.0, 22.0);
        hits.close_btn = close_rect;
        if close_rect.contains(snap.hover_x, snap.hover_y) {
            if let Some(b) = self.brush(theme.button_hover_bg, opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: close_rect.to_d2d(),
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &b,
                );
            }
        }
        self.draw_text("×", &self.fmt_badge, close_rect, theme.text_secondary, opacity);

        // Copy button
        let copied = snap.copied_active && snap.copied_history_idx.is_none();
        let copy_w = if copied { 64.0 } else { 52.0 };
        let copy_rect = RectF::new(close_rect.x - copy_w - 6.0, footer_y + 5.0, copy_w, 24.0);
        hits.copy_btn = copy_rect;
        let copy_hover = copy_rect.contains(snap.hover_x, snap.hover_y);

        if copied {
            if let Some(b) = self.brush(theme.accent_success, 0.20 * opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: copy_rect.to_d2d(),
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &b,
                );
            }
            self.draw_text(
                "✓ 已复制",
                &self.fmt_badge,
                copy_rect,
                theme.accent_success,
                opacity,
            );
        } else {
            let bg_c = if copy_hover {
                theme.button_hover_bg
            } else {
                theme.button_bg
            };
            if let Some(b) = self.brush(bg_c, opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: copy_rect.to_d2d(),
                        radiusX: 7.0,
                        radiusY: 7.0,
                    },
                    &b,
                );
            }
            self.draw_text("复制", &self.fmt_badge, copy_rect, theme.button_text, opacity);
        }

        // Countdown progress bar
        if snap.result_duration_sec > 0.0 {
            let ratio = (snap.result_remaining_sec / snap.result_duration_sec).clamp(0.0, 1.0);
            let bar_w = (rect.w - 32.0) * ratio;
            if bar_w > 1.0 {
                if let Some(b) = self.brush(theme.accent_success, 0.58 * opacity) {
                    self.rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: RectF::new(rect.x + 16.0, rect.bottom() - 3.4, bar_w, 2.2)
                                .to_d2d(),
                            radiusX: 1.1,
                            radiusY: 1.1,
                        },
                        &b,
                    );
                }
            }
        }

        self.rt.PopAxisAlignedClip();
    }

    unsafe fn paint_history_drawer(
        &self,
        snap: &RenderSnapshot<'_>,
        rect: RectF,
        opacity: f32,
        hits: &mut HitRects,
    ) {
        let radius = 16.0;
        let theme = snap.theme;
        self.draw_soft_shadow(rect, radius, theme.shadow, false, opacity);

        let rr = D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: radius,
            radiusY: radius,
        };
        if let Some(bg) = self.brush(theme.card_bg, opacity) {
            self.rt.FillRoundedRectangle(&rr, &bg);
        }
        if let Some(bd) = self.brush(theme.card_border, opacity) {
            self.rt.DrawRoundedRectangle(&rr, &bd, 1.0, None);
        }

        self.rt.PushAxisAlignedClip(
            &rect.adjusted(1.0, 1.0, -1.0, -1.0).to_d2d(),
            D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        );

        let header_h = 38.0;
        let scrollable = snap.history.len() > MAX_VISIBLE_HISTORY;
        let hint = if scrollable {
            "点击复制 · 滚轮查看更多"
        } else {
            "点击任意一条即可复制到剪贴板"
        };
        self.draw_text(
            hint,
            &self.fmt_meta,
            RectF::new(rect.x + 16.0, rect.y, rect.w - 120.0, header_h),
            theme.text_muted,
            opacity,
        );

        // Close button
        let close_rect = RectF::new(rect.right() - 34.0, rect.y + 8.0, 22.0, 22.0);
        hits.close_btn = close_rect;
        if close_rect.contains(snap.hover_x, snap.hover_y) {
            if let Some(b) = self.brush(theme.button_hover_bg, opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: close_rect.to_d2d(),
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &b,
                );
            }
        }
        self.draw_text("×", &self.fmt_badge, close_rect, theme.text_secondary, opacity);

        // Clear button
        if !snap.history.is_empty() {
            let clear_rect = RectF::new(close_rect.x - 46.0, rect.y + 8.0, 40.0, 22.0);
            hits.clear_btn = clear_rect;
            let bg_c = if clear_rect.contains(snap.hover_x, snap.hover_y) {
                theme.button_hover_bg
            } else {
                theme.button_bg
            };
            if let Some(b) = self.brush(bg_c, opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: clear_rect.to_d2d(),
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    &b,
                );
            }
            self.draw_text("清空", &self.fmt_meta_center, clear_rect, theme.text_secondary, opacity);
        }

        if let Some(div) = self.brush(theme.divider, opacity) {
            self.rt.DrawLine(
                D2D_POINT_2F {
                    x: rect.x + 14.0,
                    y: rect.y + header_h,
                },
                D2D_POINT_2F {
                    x: rect.right() - 14.0,
                    y: rect.y + header_h,
                },
                &div,
                1.0,
                None,
            );
        }

        if snap.history.is_empty() {
            let empty_msg = format!("暂无识别记录 · 按 {} 开始说话", snap.hotkey_label);
            self.draw_text(
                &empty_msg,
                &self.fmt_pill_center,
                RectF::new(rect.x, rect.y + header_h, rect.w, rect.h - header_h),
                theme.text_muted,
                opacity,
            );
            self.rt.PopAxisAlignedClip();
            return;
        }

        let mut y = rect.y + header_h + 4.0;
        let row_h = 38.0;
        let max_scroll = snap.history.len().saturating_sub(MAX_VISIBLE_HISTORY);
        let start = snap.history_scroll.min(max_scroll);
        let end = (start + MAX_VISIBLE_HISTORY).min(snap.history.len());
        let right_pad = if scrollable { 15.0 } else { 8.0 };

        for idx in start..end {
            let item = &snap.history[idx];
            let row_rect = RectF::new(rect.x + 8.0, y, rect.w - 8.0 - right_pad, row_h - 2.0);
            hits.history_rows.push((idx, row_rect));

            if row_rect.contains(snap.hover_x, snap.hover_y) {
                if let Some(b) = self.brush(theme.hover_row_bg, opacity) {
                    self.rt.FillRoundedRectangle(
                        &D2D1_ROUNDED_RECT {
                            rect: row_rect.to_d2d(),
                            radiusX: 8.0,
                            radiusY: 8.0,
                        },
                        &b,
                    );
                }
            }

            self.draw_text(
                &item.timestamp,
                &self.fmt_meta,
                RectF::new(row_rect.x + 10.0, row_rect.y, 54.0, row_rect.h),
                theme.text_muted,
                opacity,
            );

            let is_copied = snap.copied_active && snap.copied_history_idx == Some(idx);
            let right_reserve = if is_copied { 64.0 } else { 14.0 };
            let avail_w = (row_rect.w - 72.0 - right_reserve).max(40.0);
            let one_line = item.text.replace(['\r', '\n'], " ");

            self.draw_text(
                &one_line,
                &self.fmt_row,
                RectF::new(row_rect.x + 68.0, row_rect.y, avail_w, row_rect.h),
                theme.text_primary,
                opacity,
            );

            if is_copied {
                self.draw_text(
                    "✓ 已复制",
                    &self.fmt_badge_right,
                    RectF::new(row_rect.right() - 58.0, row_rect.y, 50.0, row_rect.h),
                    theme.accent_success,
                    opacity,
                );
            }

            y += row_h;
        }

        if scrollable {
            let track_x = rect.right() - 9.0;
            let track_y = rect.y + header_h + 6.0;
            let track_h = (rect.bottom() - track_y - 8.0).max(24.0);
            let total = snap.history.len() as f32;
            let thumb_h = (track_h * (MAX_VISIBLE_HISTORY as f32 / total)).clamp(20.0, track_h);
            let ratio = if max_scroll > 0 {
                (start as f32 / max_scroll as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_y = track_y + (track_h - thumb_h) * ratio;

            if let Some(track_b) = self.brush(theme.divider, 0.55 * opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: RectF::new(track_x, track_y, 3.0, track_h).to_d2d(),
                        radiusX: 1.5,
                        radiusY: 1.5,
                    },
                    &track_b,
                );
            }
            if let Some(thumb_b) = self.brush(theme.text_muted, 0.72 * opacity) {
                self.rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: RectF::new(track_x, thumb_y, 3.0, thumb_h).to_d2d(),
                        radiusX: 1.5,
                        radiusY: 1.5,
                    },
                    &thumb_b,
                );
            }
        }

        self.rt.PopAxisAlignedClip();
    }

    unsafe fn destroy_dib(&mut self) {
        if !self.mem_dc.is_invalid() {
            if !self.old_obj.is_invalid() {
                SelectObject(self.mem_dc, self.old_obj);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
            }
            let _ = DeleteDC(self.mem_dc);
        }
        self.mem_dc = HDC::default();
        self.bitmap = HBITMAP::default();
        self.old_obj = HGDIOBJ::default();
        self.dib_bits = std::ptr::null_mut();
    }
}

impl Drop for D2DRenderer {
    fn drop(&mut self) {
        unsafe {
            self.destroy_dib();
        }
    }
}

pub fn format_idle_label(hotkey: &str, history_len: usize) -> String {
    let base = if hotkey.is_empty() {
        "CapsWriter".to_string()
    } else {
        format!("{hotkey} 待命")
    };
    if history_len > 99 {
        format!("{base} · 99+")
    } else if history_len > 0 {
        format!("{base} · {history_len}")
    } else {
        base
    }
}

pub fn format_result_pill_title(refined: bool, latency: f32) -> String {
    let base = if refined { "已润色" } else { "识别完成" };
    if latency > 0.0 {
        format!("{base} · {latency:.2}s")
    } else {
        base.to_string()
    }
}

fn compute_rects(snap: &RenderSnapshot<'_>) -> (RectF, RectF) {
    let cx = CANVAS_W * 0.5;
    let pw = snap.cur_pill_w;
    let ph = snap.cur_pill_h;
    let py = if snap.expand_upward {
        CANVAS_H - PILL_EDGE_PAD - ph
    } else {
        PILL_EDGE_PAD
    };
    let pill = RectF::new(cx - pw * 0.5, py, pw, ph);

    let cw = snap.cur_card_w;
    let ch = snap.cur_card_h;
    let slide = (1.0 - snap.cur_card_prog) * 10.0;
    let cy = if snap.expand_upward {
        pill.y - CARD_GAP - ch + slide
    } else {
        pill.bottom() + CARD_GAP - slide
    };
    let card = RectF::new(cx - cw * 0.5, cy, cw, ch);
    (pill, card)
}

unsafe fn create_dc_render_target(factory: &ID2D1Factory, dpi: f32) -> Result<ID2D1DCRenderTarget> {
    let props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: dpi,
        dpiY: dpi,
        usage: D2D1_RENDER_TARGET_USAGE_NONE,
        minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
    };
    let rt = factory.CreateDCRenderTarget(&props)?;
    rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
    Ok(rt)
}

#[allow(clippy::too_many_arguments)]
unsafe fn make_format(
    factory: &IDWriteFactory,
    family: windows::core::PCWSTR,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: bool,
    ellipsis: bool,
) -> Result<IDWriteTextFormat> {
    let fmt = factory.CreateTextFormat(
        family,
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("zh-CN"),
    )?;
    fmt.SetTextAlignment(align)?;
    fmt.SetParagraphAlignment(valign)?;
    fmt.SetWordWrapping(if wrap {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    })?;
    if ellipsis {
        if let Ok(sign) = factory.CreateEllipsisTrimmingSign(&fmt) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, &sign);
        }
    }
    Ok(fmt)
}

unsafe fn create_dib_surface(
    dpi: f32,
) -> Result<(HDC, HBITMAP, HGDIOBJ, *mut u8, i32, i32)> {
    let scale = dpi / 96.0;
    let phys_w = (CANVAS_W * scale).round().max(1.0) as i32;
    let phys_h = (CANVAS_H * scale).round().max(1.0) as i32;

    let mem_dc = CreateCompatibleDC(HDC::default());
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: phys_w,
            biHeight: -phys_h, // Top-down DIB required by Direct2D
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
    let old_obj = SelectObject(mem_dc, bitmap);
    Ok((mem_dc, bitmap, old_obj, bits as *mut u8, phys_w, phys_h))
}
