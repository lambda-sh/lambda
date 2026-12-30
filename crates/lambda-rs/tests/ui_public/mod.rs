//! Exercise the same controls as the unit tests through the exported API.

use lambda::ui::*;

#[path = "../../src/ui/test_widgets.rs"]
mod test_widgets;
use test_widgets::{
  Heading,
  Slider,
};

mod mount;
mod tree;
