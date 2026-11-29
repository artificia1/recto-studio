pub mod barcodes;
pub mod color;
pub mod equations;
pub mod fonts;
pub mod hyphenation;
pub mod knuth_plass;
pub mod story_layout;
pub mod wrap_geometry;

pub use barcodes::{generate_ean13_bars, generate_ean13_svg, generate_qr_matrix, generate_qr_svg};
pub use color::{
    adjustment_lookup, apply_image_adjustments, color_to_cmyk, convert_cmyk_to_rgb_icc,
    convert_rgb_to_cmyk_icc, decode_rgba_from_bytes, encode_rgba_png, get_freetone_color,
    inspect_icc_header, render_svg_to_rgba, safe_spot_name, FREETONE_PALETTE,
};
pub use equations::{render_equation, EQUATION_TEMPLATES};
pub use fonts::{FontManager, LoadedFont, ShapedRun};
pub use hyphenation::{cjk_groups, cjk_run_tokens, graphemes, hyphenate_language};
pub use knuth_plass::{
    format_open_type_text, segment_text_with_grep, ComposerOptions, KnuthPlassComposer,
};
pub use story_layout::{
    compose_footnotes, layout_content_tables, layout_story_paragraphs, reflow_story_frames,
    StoryLayoutOptions,
};
pub use wrap_geometry::{available_text_interval, calculate_image_fitting, prepare_wrap_obstacles};
