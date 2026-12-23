//! The page's icons, inlined: one path is cheaper than a request.

use leptos::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Alert,
    Back,
    Chart,
    Close,
    Copy,
    Down,
    Pending,
    Remove,
    Verified,
}

impl Glyph {
    const fn path(self) -> &'static str {
        match self {
            Self::Alert => {
                "M2.75 10a7.25 7.25 0 1 0 14.5 0a7.25 7.25 0 1 0-14.5 0M10 6.5v4M10 13.5h.01"
            }
            Self::Back => "M12 5l-5 5 5 5",
            Self::Chart => "M4 16V10M10 16V4M16 16V7",
            Self::Close => "M5 5l10 10M15 5L5 15",
            Self::Copy => {
                "M8.5 7h7A1.5 1.5 0 0 1 17 8.5v7a1.5 1.5 0 0 1-1.5 1.5h-7A1.5 1.5 0 0 1 7 15.5v-7A1.5 1.5 0 0 1 8.5 7M13 7V4.5A1.5 1.5 0 0 0 11.5 3h-7A1.5 1.5 0 0 0 3 4.5v7A1.5 1.5 0 0 0 4.5 13H7"
            }
            Self::Down => "M5 8l5 5 5-5",
            Self::Pending => {
                "M2.75 10a7.25 7.25 0 1 0 14.5 0a7.25 7.25 0 1 0-14.5 0M10 6.5v3.75l2.5 1.5"
            }
            Self::Remove => "M4 6h12M8 6V4h4v2M6 6l1 10h6l1-10",
            Self::Verified => {
                "M2.75 10a7.25 7.25 0 1 0 14.5 0a7.25 7.25 0 1 0-14.5 0M7 10.25l2 2 4-4.25"
            }
        }
    }
}

/// Decorative: whatever it sits in carries the name.
#[component]
pub fn Icon(glyph: Glyph, #[prop(default = "icon")] class: &'static str) -> impl IntoView {
    view! {
        <svg class=class viewBox="0 0 20 20" aria-hidden="true" focusable="false">
            <path d=glyph.path()></path>
        </svg>
    }
}
