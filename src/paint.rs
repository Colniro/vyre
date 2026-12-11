//! Zeichnen mit Direct2D im Software-Modus.
//!
//! Eine GPU-Oberfläche (wgpu, DirectX) lädt den Grafiktreiber in den Prozess und kostet allein
//! dadurch viel Speicher. Vyre zeichnet nur, wenn sich etwas ändert, deshalb reicht die CPU. Ein einziges
//! Zeichenziel wird für alle Fenster benutzt und jeweils nur an den Bereich gebunden, der neu
//! gezeichnet wird.

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::HDC;
use windows::core::{HSTRING, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8, pub f32);

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b, 1.0)
    }

    pub const fn alpha(self, a: f32) -> Self {
        Self(self.0, self.1, self.2, a)
    }

    /// Als Win32-Farbe (0x00BBGGRR).
    pub fn colorref(self) -> u32 {
        self.0 as u32 | (self.1 as u32) << 8 | (self.2 as u32) << 16
    }

    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.0 as f32 / 255.0, g: self.1 as f32 / 255.0, b: self.2 as f32 / 255.0, a: self.3 }
    }
}

/// Farbe für den Anfangsbuchstaben einer Seite, immer gleich pro Host.
pub fn host_color(host: &str) -> Color {
    let hash = host.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    // Nachmischen, sonst landen ähnlich lange Namen bei ähnlichen Farben.
    let hash = (hash ^ hash >> 15).wrapping_mul(0x2c1b_3c6d);
    let h = ((hash >> 8) % 360) as f32 / 60.0;
    let (s, v) = (0.45, 0.62);
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let f = |t: f32| ((t + v - c) * 255.0) as u8;
    Color::rgb(f(r), f(g), f(b))
}

/// Rechteck in geräteunabhängigen Pixeln.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn inset(self, d: f32) -> Self {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }

    /// In physischen Pixeln.
    pub fn px(self, scale: f32) -> RECT {
        let r = |v: f32| (v * scale).round() as i32;
        RECT { left: r(self.x), top: r(self.y), right: r(self.x + self.w), bottom: r(self.y + self.h) }
    }

    fn d2d(self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Small,
    Body,
    Bold,
    Title,
    /// Symbole aus "Segoe Fluent Icons".
    Icon,
    SmallIcon,
    Tiny,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
}

pub struct Painter {
    target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    fonts: [IDWriteTextFormat; 7],
}

impl Painter {
    pub fn new() -> Result<Self> {
        // SAFETY: COM-Objekte werden nur auf dem UI-Thread erzeugt und benutzt.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                ..Default::default()
            };
            let target = factory.CreateDCRenderTarget(&props)?;
            let brush = target.CreateSolidColorBrush(&Color::rgb(0, 0, 0).d2d(), None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text = w!("Segoe UI Variable Text");
            let icons = w!("Segoe Fluent Icons");
            let font = |name, weight, size: f32| -> Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    name,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("de-de"),
                )?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let sign = dwrite.CreateEllipsisTrimmingSign(&f)?;
                let trimming =
                    DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                f.SetTrimming(&trimming, &sign)?;
                Ok(f)
            };
            let fonts = [
                font(text, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
                font(text, DWRITE_FONT_WEIGHT_NORMAL, 13.5)?,
                font(text, DWRITE_FONT_WEIGHT_SEMI_BOLD, 13.5)?,
                font(text, DWRITE_FONT_WEIGHT_SEMI_BOLD, 24.0)?,
                font(icons, DWRITE_FONT_WEIGHT_NORMAL, 15.0)?,
                font(icons, DWRITE_FONT_WEIGHT_NORMAL, 10.0)?,
                font(text, DWRITE_FONT_WEIGHT_SEMI_BOLD, 9.5)?,
            ];
            Ok(Self { target, brush, fonts })
        }
    }

    /// Zweiter Verweis auf dieselben Objekte (kopiert nichts).
    pub fn share(&self) -> Self {
        Self { target: self.target.clone(), brush: self.brush.clone(), fonts: self.fonts.clone() }
    }

    /// Zeichnet den Bereich `zone` eines Fensters. `f` arbeitet in Fensterkoordinaten.
    pub fn zone(&self, hdc: HDC, zone: Rect, scale: f32, f: impl FnOnce(&Self)) {
        let px = zone.px(scale);
        if px.right <= px.left || px.bottom <= px.top {
            return;
        }
        // SAFETY: hdc stammt aus BeginPaint und gilt, bis das Zeichnen fertig ist.
        unsafe {
            if self.target.BindDC(hdc, &px).is_err() {
                return;
            }
            self.target.SetDpi(96.0 * scale, 96.0 * scale);
            self.target.BeginDraw();
            let move_by = Matrix3x2::translation(-px.left as f32 / scale, -px.top as f32 / scale);
            self.target.SetTransform(&move_by);
            f(self);
            if let Err(e) = self.target.EndDraw(None, None) {
                log::warn!("Zeichnen: {e}");
            }
        }
    }

    fn brush(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.d2d()) };
        &self.brush
    }

    pub fn fill(&self, r: Rect, c: Color) {
        unsafe { self.target.FillRectangle(&r.d2d(), self.brush(c)) };
    }

    pub fn round(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.FillRoundedRectangle(&rr, self.brush(c)) };
    }

    pub fn outline(&self, r: Rect, radius: f32, c: Color) {
        let rr = D2D1_ROUNDED_RECT { rect: r.inset(0.5).d2d(), radiusX: radius, radiusY: radius };
        unsafe { self.target.DrawRoundedRectangle(&rr, self.brush(c), 1.0, None) };
    }

    pub fn dot(&self, x: f32, y: f32, radius: f32, c: Color) {
        let e = D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: radius, radiusY: radius };
        unsafe { self.target.FillEllipse(&e, self.brush(c)) };
    }

    /// Eine Zeile Text, senkrecht in `r` zentriert und mit "…" gekürzt.
    pub fn text(&self, r: Rect, text: &str, font: Font, align: Align, c: Color) {
        if r.w <= 0.0 || text.is_empty() {
            return;
        }
        let f = &self.fonts[font as usize];
        // Sehr lange Titel kosten sonst unnötig Layout-Zeit.
        let short: String = text.chars().take(300).collect();
        let wide = HSTRING::from(short);
        unsafe {
            let _ = f.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            });
            self.target.DrawText(
                &wide,
                f,
                &r.d2d(),
                self.brush(c),
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    pub fn icon(&self, r: Rect, glyph: char, font: Font, c: Color) {
        self.text(r, glyph.encode_utf8(&mut [0; 4]), font, Align::Center, c);
    }

    /// Alles Weitere bis [`Self::unclip`] nur innerhalb von `r` zeichnen.
    pub fn clip(&self, r: Rect) {
        unsafe { self.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
    }

    pub fn unclip(&self) {
        unsafe { self.target.PopAxisAlignedClip() };
    }
}
