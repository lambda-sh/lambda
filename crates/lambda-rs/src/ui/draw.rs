//! Widget-local groups in shared, reusable recording storage.

use std::ops::Range;

use super::{
  next_identity,
  Point,
  Rect,
  UiError,
  Widget,
};
use crate::{
  render::texture::Texture,
  text::TextLayout,
};

/// One logical draw in the order issued by the widget.
enum Command {
  /// A solid fill in straight linear color.
  Fill {
    /// Logical destination before clipping.
    bounds: Rect,
    /// Red, green, blue and alpha in the inclusive range zero to one.
    color: [f32; 4],
  },
  /// The entire sampled image mapped to the destination.
  Image {
    /// Keep the shared texture allocation alive until the recording clears.
    _texture: Texture,
    /// Logical image bounds before clipping.
    bounds: Rect,
  },
  /// An immutable layout, including its font references and paint.
  Text {
    /// Shared shaped content retained independently of the widget.
    layout: TextLayout,
    /// Top left of the layout in logical pixels.
    origin: Point,
  },
}

impl Command {
  /// Checks draw inputs, including geometry from struct literals.
  ///
  /// # Returns
  /// Success when the operation can be recorded.
  ///
  /// # Errors
  /// Identifies an invalid color or unrepresentable destination.
  fn validate(&self) -> Result<(), &'static str> {
    let bounds = match self {
      Self::Fill { bounds, color } => {
        if !color.iter().all(|value| (0.0..=1.0).contains(value)) {
          return Err("fill components must be finite and in 0..=1");
        }
        *bounds
      }
      Self::Image { bounds, .. } => *bounds,
      Self::Text { layout, origin } => {
        let [width, height] = layout.size();
        Rect {
          x: origin.x,
          y: origin.y,
          width,
          height,
        }
      }
    };

    return Rect::new(bounds.x, bounds.y, bounds.width, bounds.height)
      .map(|_| ())
      .map_err(|_| "draw bounds must be finite with nonnegative sizes");
  }
}

/// Reusable storage for recording individual widgets without a GPU.
///
/// Widgets share one sequence of commands. Clear it between recordings
/// to release resource references while retaining the allocated capacity.
pub struct UiRecorder {
  /// Process-wide owner for rejecting groups from other recorders.
  identity: u64,
  /// Callback sequence, never reset when command storage is cleared.
  group: u64,
  /// Owned commands in paint order across all successful callbacks.
  commands: Vec<Command>,
}

impl UiRecorder {
  /// Creates an empty recorder without allocating command storage.
  ///
  /// # Returns
  /// A recorder with a unique group namespace.
  ///
  /// # Errors
  /// Returns [`UiError::IdentityExhausted`] if no owner identity remains.
  pub fn new() -> Result<Self, UiError> {
    return Ok(Self {
      identity: next_identity()?,
      group: 0,
      commands: Vec::new(),
    });
  }

  /// Appends a single widget's commands to the recording.
  ///
  /// # Arguments
  /// - `widget` - Control to paint. Its borrow ends with this call.
  ///
  /// # Returns
  /// The accepted group, including an empty group for a widget with no ink.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidDraw`] for an invalid command, multiple lists
  /// or a group from another callback. Earlier groups stay intact.
  /// [`UiError::IdentityExhausted`] indicates a spent callback sequence.
  pub fn record(&mut self, widget: &dyn Widget) -> Result<UiDrawList, UiError> {
    return self.record_with(|context| widget.render(context));
  }

  /// Limits the writes from a callback to one validated group.
  ///
  /// # Arguments
  /// - `render` - Widget callback with temporary access to this recorder.
  ///
  /// # Returns
  /// The accepted range in paint order.
  ///
  /// # Errors
  /// Rejects a spent sequence, malformed input or an unrelated group.
  fn record_with(
    &mut self,
    render: impl FnOnce(&mut UiRenderContext<'_>) -> UiDrawList,
  ) -> Result<UiDrawList, UiError> {
    self.group = self
      .group
      .checked_add(1)
      .ok_or(UiError::IdentityExhausted)?;
    let start = self.commands.len();
    let mut context = UiRenderContext {
      recorder: self,
      lists: 0,
    };
    let list = render(&mut context);

    let validation = if context.lists != 1 {
      Err("finish exactly one draw list per widget")
    } else if list.owner != self.identity || list.group != self.group {
      Err("return the list created by this callback")
    } else {
      self.commands[start..]
        .iter()
        .try_for_each(Command::validate)
    };

    if let Err(reason) = validation {
      self.commands.truncate(start);
      return Err(UiError::InvalidDraw {
        group: self.group,
        reason,
      });
    }
    return Ok(list);
  }

  /// Releases all recorded draws and keeps the storage for the next frame.
  pub fn clear(&mut self) {
    self.commands.clear();
  }
}

/// A widget's temporary access to the recorder during [`Widget::render`].
pub struct UiRenderContext<'draw> {
  /// Storage shared by successive callbacks.
  recorder: &'draw mut UiRecorder,
  /// Saturating count so repeated requests can never appear valid again.
  lists: u8,
}

impl UiRenderContext<'_> {
  /// Starts the only draw list for this widget.
  ///
  /// # Returns
  /// A builder borrowing storage until [`UiDrawListBuilder::finish`].
  pub fn draw_list(&mut self) -> UiDrawListBuilder<'_> {
    self.lists = self.lists.saturating_add(1);
    return UiDrawListBuilder {
      start: self.recorder.commands.len(),
      recorder: self.recorder,
    };
  }
}

/// Appends draws directly to the parent recorder without a per-widget vector.
#[must_use = "return the finished group from Widget::render"]
pub struct UiDrawListBuilder<'draw> {
  /// Index of the first command for this group.
  start: usize,
  /// Exclusive recorder access for this group.
  recorder: &'draw mut UiRecorder,
}

impl UiDrawListBuilder<'_> {
  /// Paints a solid rectangle.
  ///
  /// # Arguments
  /// - `bounds` - Destination in logical pixels.
  /// - `color` - Straight linear red, green, blue and alpha in `0..=1`.
  pub fn fill_rect(&mut self, bounds: Rect, color: [f32; 4]) {
    self.recorder.commands.push(Command::Fill { bounds, color });
  }

  /// Maps the entire texture into a rectangle.
  ///
  /// # Arguments
  /// - `texture` - Texture whose shared allocation the recording retains.
  /// - `bounds` - Unclipped destination in logical pixels.
  pub fn draw_image(&mut self, texture: &Texture, bounds: Rect) {
    self.recorder.commands.push(Command::Image {
      _texture: texture.clone(),
      bounds,
    });
  }

  /// Records a label without reshaping it.
  ///
  /// # Arguments
  /// - `layout` - Immutable text layout retained by the recording.
  /// - `origin` - Logical top-left position of the layout.
  pub fn draw_text(&mut self, layout: &TextLayout, origin: Point) {
    self.recorder.commands.push(Command::Text {
      layout: layout.clone(),
      origin,
    });
  }

  /// Ends this group and releases the mutable recorder borrow.
  ///
  /// # Returns
  /// An opaque range to return from the current [`Widget::render`] call.
  pub fn finish(self) -> UiDrawList {
    return UiDrawList {
      owner: self.recorder.identity,
      group: self.recorder.group,
      range: self.start..self.recorder.commands.len(),
    };
  }
}

/// A finished group in one recording, without ownership of its resources.
#[derive(Debug)]
#[must_use = "return this group to the current recording callback"]
pub struct UiDrawList {
  /// Identity of the recorder that owns the commands.
  owner: u64,
  /// Callback sequence within the owner, including empty groups.
  group: u64,
  /// Contiguous command indices, ending just past the last draw.
  range: Range<usize>,
}

impl UiDrawList {
  /// Counts the operations recorded for the widget.
  ///
  /// # Returns
  /// The original command count, including any zero-area draws.
  pub fn len(&self) -> usize {
    return self.range.len();
  }

  /// Checks whether the widget issued any operations.
  ///
  /// # Returns
  /// True for an empty group and false if it recorded at least one draw.
  pub fn is_empty(&self) -> bool {
    return self.range.is_empty();
  }
}

#[cfg(test)]
mod tests;
