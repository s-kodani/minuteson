pub(crate) use mon_recording::recording_confirmation::{StopDecision, StopDecisionStore};

// Convert the clicked button's CSS-pixel rectangle to physical desktop
// coordinates before positioning the separate native popup. Invalid or stale
// rectangles fall back to the source window's edge instead of moving offscreen.
pub fn css_anchor_to_physical(
    inner_origin: (i32, i32),
    inner_size: (u32, u32),
    rect: (i32, i32, u32, u32),
    scale: f64,
) -> Option<(i32, i32, u32, u32)> {
    if rect.0 < 0 || rect.1 < 0 || rect.2 == 0 || rect.3 == 0 || !scale.is_finite() || scale <= 0.0
    {
        return None;
    }
    let scaled = |value: u32| -> Option<u32> {
        let physical = (f64::from(value) * scale).round();
        if physical < 0.0 || physical > f64::from(u32::MAX) {
            None
        } else {
            u32::try_from(physical as u64).ok()
        }
    };
    let (x, y, width, height) = (
        scaled(rect.0 as u32)?,
        scaled(rect.1 as u32)?,
        scaled(rect.2)?,
        scaled(rect.3)?,
    );
    if width == 0
        || height == 0
        || u64::from(x) + u64::from(width) > u64::from(inner_size.0) + 2
        || u64::from(y) + u64::from(height) > u64::from(inner_size.1) + 2
    {
        return None;
    }
    Some((
        i32::try_from(i64::from(inner_origin.0) + i64::from(x)).ok()?,
        i32::try_from(i64::from(inner_origin.1) + i64::from(y)).ok()?,
        width,
        height,
    ))
}

// A small, non-modal window follows the clicked stop button. OS-initiated
// requests without a button fall back to the source window's edge.
pub fn popup_position(
    origin: (i32, i32),
    area: (u32, u32),
    source: (i32, i32),
    source_size: (u32, u32),
    anchor: Option<(i32, i32, u32, u32)>,
    popup: (u32, u32),
    mini: bool,
    scale: f64,
) -> (i32, i32) {
    let margin = (12.0 * scale).round() as i64;
    let gap = (8.0 * scale).round() as i64;
    let clamp = |candidate: i64, start: i32, extent: u32, size: u32| {
        let low = i64::from(start) + margin;
        let high = i64::from(start) + i64::from(extent) - i64::from(size) - margin;
        if high < low {
            start
        } else {
            candidate.clamp(low, high) as i32
        }
    };
    let (x, below, above) = if let Some((ax, ay, aw, ah)) = anchor {
        (
            i64::from(ax) + i64::from(aw) - i64::from(popup.0),
            i64::from(ay) + i64::from(ah) + gap,
            i64::from(ay) - i64::from(popup.1) - gap,
        )
    } else {
        (
            i64::from(source.0) + i64::from(source_size.0) - i64::from(popup.0) - margin,
            i64::from(source.1) + i64::from(source_size.1) + gap,
            i64::from(source.1) - i64::from(popup.1) - gap,
        )
    };
    let y = if mini || anchor.is_some() {
        if below + i64::from(popup.1) <= i64::from(origin.1) + i64::from(area.1) - margin {
            below
        } else {
            above
        }
    } else {
        i64::from(source.1) + (68.0 * scale).round() as i64
    };
    (
        clamp(x, origin.0, area.0, popup.0),
        clamp(y, origin.1, area.1, popup.1),
    )
}

pub fn fitted_size(area: (u32, u32), scale: f64) -> Result<(u32, u32), String> {
    if area.0 == 0 || area.1 == 0 || !scale.is_finite() || scale <= 0.0 {
        return Err("確認用の画面領域を検証できません".into());
    }
    Ok((
        ((420.0 * scale).round() as u32).max(1).min(area.0),
        ((280.0 * scale).round() as u32).max(1).min(area.1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_size_uses_target_dpi_and_fits_small_work_area() {
        assert_eq!(fitted_size((1920, 1080), 2.0).unwrap(), (840, 560));
        assert_eq!(fitted_size((800, 600), 2.0).unwrap(), (800, 560));
        assert!(fitted_size((0, 600), 1.0).is_err());
        assert!(fitted_size((800, 600), f64::NAN).is_err());
    }

    #[test]
    fn popup_follows_origin_and_fits_negative_monitor_coordinates() {
        assert_eq!(
            popup_position(
                (-1920, -1080),
                (1920, 1040),
                (-1700, -900),
                (1000, 700),
                None,
                (420, 280),
                false,
                1.0,
            ),
            (-1132, -832)
        );
        assert_eq!(
            popup_position(
                (-1920, -1080),
                (1920, 1040),
                (-1800, -200),
                (360, 116),
                None,
                (420, 280),
                true,
                1.0,
            ),
            (-1872, -488)
        );
        assert_eq!(
            popup_position(
                (10, 20),
                (200, 200),
                (10, 20),
                (200, 200),
                None,
                (200, 200),
                true,
                1.0
            ),
            (10, 20)
        );
        assert_eq!(
            popup_position(
                (-1920, -1080),
                (1920, 1040),
                (-1700, -900),
                (1000, 700),
                Some((-900, -840, 88, 40)),
                (420, 280),
                false,
                1.0,
            ),
            (-1232, -792)
        );
        assert_eq!(
            popup_position(
                (-1920, -1080),
                (1920, 1040),
                (-1600, -200),
                (360, 116),
                Some((-1500, -100, 36, 32)),
                (420, 280),
                true,
                1.0,
            ),
            (-1884, -388)
        );
    }

    #[test]
    fn css_button_anchor_uses_webview_origin_and_retina_scale() {
        assert_eq!(
            css_anchor_to_physical((-1800, -900), (1200, 800), (500, 32, 36, 36), 2.0),
            Some((-800, -836, 72, 72))
        );
        assert_eq!(
            css_anchor_to_physical((-100, 200), (200, 200), (10, 11, 35, 35), 1.5),
            Some((-85, 217, 53, 53))
        );
    }

    #[test]
    fn stale_or_impossible_css_button_anchor_falls_back() {
        let origin = (0, 0);
        let size = (360, 116);
        assert_eq!(
            css_anchor_to_physical(origin, size, (-1, 10, 36, 36), 1.0),
            None
        );
        assert_eq!(
            css_anchor_to_physical(origin, size, (340, 10, 36, 36), 1.0),
            None
        );
        assert_eq!(
            css_anchor_to_physical(origin, size, (10, 10, 0, 36), 1.0),
            None
        );
        assert_eq!(
            css_anchor_to_physical(origin, size, (10, 10, 36, 36), f64::NAN),
            None
        );
        assert_eq!(
            css_anchor_to_physical(origin, size, (10, 10, 36, 36), f64::INFINITY),
            None
        );
        assert_eq!(
            css_anchor_to_physical(origin, size, (10, 10, 36, 36), 0.01),
            None
        );
        assert_eq!(
            css_anchor_to_physical((i32::MAX - 10, 0), (100, 100), (20, 0, 36, 36), 1.0),
            None
        );
    }
}
