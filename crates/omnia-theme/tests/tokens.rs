//! The generated themes: 24 colour tokens from omnia.figcraft (22, plus `bg/sheet` from the
//! 0.1 Home Option B sheet, UK8, and `status/warning` from the ERC issues popover, U6.2) plus
//! the 25 overlay tokens (13 from Q2, 4 from UQ6 and 8 from SD4/S5.3).

use omnia_theme::{GRAPHITE, GRAY, Rgba, Theme};

#[test]
fn both_themes_have_every_token() {
    assert_eq!(Theme::TOKEN_COUNT, 49);
    for theme in [&GRAPHITE, &GRAY] {
        let tokens = theme.tokens();
        assert!(tokens.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (name, colour) in tokens {
            let channels = [colour.r, colour.g, colour.b, colour.a];
            assert!(
                channels.iter().all(|c| (0.0..=1.0).contains(c)),
                "{name} = {colour:?}"
            );
        }
    }
}

#[test]
fn overlay_values_follow_q2() {
    let hex = |rgb: u32, a: u8| {
        let byte = |shift: u32| f32::from(((rgb >> shift) & 0xff) as u8) / 255.0;
        Rgba::new(byte(16), byte(8), byte(0), f32::from(a) / 255.0)
    };
    for theme in [&GRAPHITE, &GRAY] {
        assert_eq!(theme.stage_ink, hex(0x1D1D1F, 0xFF));
        assert_eq!(theme.stage_grid, hex(0x000000, 0x22));
        assert_eq!(theme.stage_select, hex(0x2F6FEB, 0xFF));
        assert_eq!(theme.probe_b, hex(0x7A5AF8, 0xFF));
        assert_eq!(theme.stage_hover, theme.stage_select_halo);
        assert_eq!(theme.stage_net_highlight, theme.stage_select);
        assert_eq!(theme.probe_a, theme.stage_select);
        assert_eq!(theme.stage_snap, theme.accent_mint);
    }
    assert_ne!(GRAPHITE.stage_snap, GRAY.stage_snap);
    assert_eq!(GRAPHITE.stage_paper, GRAY.stage_paper);
}

#[test]
fn overlay_values_follow_uq6() {
    let hex = |rgb: u32, a: u8| {
        let byte = |shift: u32| f32::from(((rgb >> shift) & 0xff) as u8) / 255.0;
        Rgba::new(byte(16), byte(8), byte(0), f32::from(a) / 255.0)
    };
    for theme in [&GRAPHITE, &GRAY] {
        assert_eq!(theme.brand_tile, hex(0xF2F2F2, 0xFF));
        assert_eq!(theme.brand_mark, hex(0x111112, 0xFF));
        assert_eq!(theme.instrument_screen, hex(0x0E0F11, 0xFF));
        assert_eq!(theme.focus_ring, theme.stage_select);
    }
}

/// UK8: the Home main sheet is `#161619` in Graphite and `#F4F4F2` in Gray.
#[test]
fn uk8_home_sheet_token_matches_the_locked_design() {
    let hex = |rgb: u32| {
        let byte = |shift: u32| f32::from(((rgb >> shift) & 0xff) as u8) / 255.0;
        Rgba::new(byte(16), byte(8), byte(0), 1.0)
    };
    assert_eq!(GRAPHITE.bg_sheet, hex(0x161619));
    assert_eq!(GRAY.bg_sheet, hex(0xF4F4F2));
}

#[test]
fn sd4_field_meter_materials_are_shared_across_themes() {
    for (name, color) in GRAPHITE
        .tokens()
        .into_iter()
        .filter(|(name, _)| name.starts_with("meter/"))
    {
        assert_eq!(
            GRAY.tokens()
                .into_iter()
                .find(|(other, _)| *other == name)
                .unwrap()
                .1,
            color
        );
    }
    assert_ne!(GRAPHITE.meter_ink, GRAPHITE.meter_glass);
    assert_ne!(GRAPHITE.meter_index, GRAPHITE.meter_label);
}
