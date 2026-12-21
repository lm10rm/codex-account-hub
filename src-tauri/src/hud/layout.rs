//! All saved coordinates are physical desktop pixels, including negative monitor origins.
use super::{Settings, Style, View};
use tauri::{Emitter, Monitor, PhysicalPosition, PhysicalSize, WebviewWindow};

pub(super) type Point = PhysicalPosition<i32>;
type Size = PhysicalSize<u32>;

pub(super) fn logical_size(style: Style, view: View) -> (f64, f64) {
    let compact = match style {
        Style::Ball => (64., 64.),
        Style::Bar => (248., 48.),
    };
    match view {
        View::Compact => compact,
        View::Detail => (264., 212.),
        View::Guide => (264., 212. + compact.1),
    }
}

#[derive(Clone, serde::Serialize)]
struct GuidePlacement {
    above: bool,
    right: bool,
}

struct Screen {
    origin: Point,
    size: Size,
    scale: f64,
}

impl From<Monitor> for Screen {
    fn from(monitor: Monitor) -> Self {
        Self {
            origin: monitor.work_area().position,
            size: monitor.work_area().size,
            scale: monitor.scale_factor(),
        }
    }
}

impl Screen {
    fn size_of(&self, style: Style, view: View) -> Size {
        let (w, h) = logical_size(style, view);
        tauri::LogicalSize::new(w, h).to_physical(self.scale)
    }

    // A dragged detail card needs a new compact anchor. On the trailing edges keep that
    // edge fixed when collapsing. In the middle of a display retain the top-left.
    fn drop_anchor(&self, settings: Settings, pos: Point, view: View) -> Point {
        if view == View::Compact {
            return pos;
        }
        let detail = self.size_of(settings.style, view);
        let compact = self.size_of(settings.style, View::Compact);
        let margin = if settings.snap {
            (18. * self.scale).round() as i32
        } else {
            0
        };
        let edge = |value: i32, end: i32, large: u32, small: u32| {
            if value >= end - large as i32 - margin {
                end - small as i32
            } else {
                value
            }
        };
        Point::new(
            edge(
                pos.x,
                self.origin.x + self.size.width as i32,
                detail.width,
                compact.width,
            ),
            edge(
                pos.y,
                self.origin.y + self.size.height as i32,
                detail.height,
                compact.height,
            ),
        )
    }

    fn placement(
        &self,
        settings: Settings,
        anchor: Option<Point>,
        view: View,
    ) -> (Point, Point, Size) {
        let compact = self.size_of(settings.style, View::Compact);
        let size = self.size_of(settings.style, view);
        let end = Point::new(
            self.origin.x + self.size.width as i32,
            self.origin.y + self.size.height as i32,
        );
        let suggested = anchor.unwrap_or_else(|| {
            Point::new(
                end.x - compact.width as i32 - (12. * self.scale).round() as i32,
                self.origin.y + (self.size.height as i32 - compact.height as i32) / 2,
            )
        });
        // Flip towards the available space before clamping. Never persist the detail card's
        // temporary top-left as the collapsed anchor.
        let axis = |value: i32, start: i32, end: i32, small: u32, large: u32| {
            let max = (end - small as i32).max(start);
            let mut base = value.clamp(start, max);
            if settings.snap {
                let range = (18. * self.scale).round() as i32;
                if base - start <= range {
                    base = start;
                } else if max - base <= range {
                    base = max;
                }
            }
            let pos = if base + large as i32 > end {
                (base + small as i32 - large as i32).max(start)
            } else {
                base
            };
            (base, pos)
        };
        let (x, left) = axis(suggested.x, self.origin.x, end.x, compact.width, size.width);
        let (y, top) = axis(
            suggested.y,
            self.origin.y,
            end.y,
            compact.height,
            size.height,
        );
        (Point::new(x, y), Point::new(left, top), size)
    }
}

pub(super) fn apply(
    window: &WebviewWindow,
    settings: Settings,
    anchor: Option<Point>,
    view: View,
) -> tauri::Result<Point> {
    let monitor = match anchor {
        Some(p) => window.monitor_from_point(p.x as f64, p.y as f64)?,
        None => None,
    };
    // Rehome a detached monitor's anchor on the primary display.
    let (screen, anchor) = match monitor {
        Some(monitor) => (Screen::from(monitor), anchor),
        None => (
            Screen::from(
                window
                    .primary_monitor()?
                    .ok_or(tauri::Error::WindowNotFound)?,
            ),
            None,
        ),
    };
    place(window, screen.placement(settings, anchor, view), view)
}

pub(super) fn after_drag(
    window: &WebviewWindow,
    settings: Settings,
    pos: Point,
    view: View,
) -> tauri::Result<Point> {
    // Use the native window's monitor, even if its top-left is temporarily off screen.
    let Some(monitor) = window.current_monitor()? else {
        return apply(window, settings, None, view);
    };
    let screen = Screen::from(monitor);
    let base = screen.drop_anchor(settings, pos, view);
    place(window, screen.placement(settings, Some(base), view), view)
}

fn place(
    window: &WebviewWindow,
    (base, pos, size): (Point, Point, Size),
    view: View,
) -> tauri::Result<Point> {
    window.set_position(pos)?;
    window.set_size(size)?;
    if view == View::Guide {
        // Keep the ball or bar at its normal desktop coordinates while the guide is open.
        window.emit_to(
            "hud",
            "hud-guide",
            GuidePlacement {
                above: pos.y < base.y,
                right: pos.x < base.x,
            },
        )?;
    }
    Ok(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Screen {
        Screen {
            origin: Point::new(-1920, -100),
            size: Size::new(1920, 1040),
            scale: 1.5,
        }
    }

    #[test]
    fn scales_snaps_and_flips_above_the_taskbar() {
        let area = screen();
        let (base, pos, size) = area.placement(
            Settings::default(),
            Some(Point::new(-115, 834)),
            View::Detail,
        );
        assert_eq!(size, Size::new(396, 318));
        assert_eq!(base, Point::new(-96, 844));
        assert_eq!(pos, Point::new(-396, 622));
        let (_, restored, _) = area.placement(Settings::default(), Some(base), View::Compact);
        assert_eq!(restored, base);
    }

    #[test]
    fn can_disable_snapping_but_cannot_restore_outside_work_area() {
        let settings = Settings {
            snap: false,
            style: Style::Bar,
            ..Default::default()
        };
        let (base, pos, size) =
            screen().placement(settings, Some(Point::new(i32::MIN, -95)), View::Compact);
        assert_eq!(base, Point::new(-1920, -95));
        assert_eq!(pos, base);
        assert_eq!(size, Size::new(372, 72));
    }

    #[test]
    fn moving_details_does_not_carry_over_a_previous_edge_offset() {
        let area = screen();
        let settings = Settings::default();
        let left = area.drop_anchor(settings, Point::new(-1950, 120), View::Detail);
        let (base, detail, _) = area.placement(settings, Some(left), View::Detail);
        assert_eq!(base, Point::new(-1920, 120));
        assert_eq!(base, detail);
        let right = area.drop_anchor(settings, Point::new(-404, 609), View::Detail);
        let (base, detail, _) = area.placement(settings, Some(right), View::Detail);
        assert_eq!(base, Point::new(-96, 844));
        assert_eq!(detail, Point::new(-396, 622));
    }

    #[test]
    fn guide_keeps_the_compact_anchor_at_all_four_corners() {
        let area = screen();
        for style in [Style::Ball, Style::Bar] {
            let settings = Settings {
                style,
                ..Default::default()
            };
            let compact = area.size_of(style, View::Compact);
            for x in [-1920, -1] {
                for y in [-100, 939] {
                    let (base, pos, size) =
                        area.placement(settings, Some(Point::new(x, y)), View::Guide);
                    assert_eq!(size.width, 396);
                    assert_eq!(size.height, 318 + compact.height);
                    assert_eq!(
                        base.x - pos.x,
                        if x == -1 {
                            (size.width - compact.width) as i32
                        } else {
                            0
                        }
                    );
                    assert_eq!(base.y - pos.y, if y == 939 { 318 } else { 0 });
                    assert_eq!(area.placement(settings, Some(base), View::Compact).1, base);
                }
            }
        }
    }
}
