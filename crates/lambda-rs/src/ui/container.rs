//! Ordered row and column descriptions consumed during construction.

use std::any::Any;

use super::{
  geometry::validate_distance,
  Constraints,
  Extent,
  Insets,
  Invalidation,
  Rect,
  UiBuilder,
  UiDrawList,
  UiError,
  UiRenderContext,
  Widget,
  WidgetId,
};

/// How a child requests space along its parent's main axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Size {
  /// Use the child's measured size.
  #[default]
  Content,
  /// Reserve a finite, nonnegative number of logical pixels.
  Fixed(f32),
  /// Request this fraction of the available extent, from zero to one.
  Percent(f32),
  /// Share surplus space in proportion to this positive finite weight.
  Grow(f32),
}

/// How a container clips its children.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
  /// Intersect the inherited clip with the container's bounds.
  #[default]
  Clip,
  /// Keep the inherited clip, including any limits imposed by ancestors.
  Visible,
}

/// Keeps the concrete widget accessible for both allocation and cleanup.
trait OwnedChild: Widget {
  /// Transfers the widget to the construction scope.
  ///
  /// # Arguments
  /// - `builder` - Scope that will own the new allocation.
  ///
  /// # Returns
  /// The new provisional identity.
  ///
  /// # Errors
  /// Propagates invalid container distances.
  fn allocate(
    self: Box<Self>,
    builder: &mut UiBuilder<'_>,
  ) -> Result<WidgetId, UiError>;
}

impl<T: Widget> OwnedChild for T {
  /// Allocates the original concrete type through [`UiBuilder::create`].
  ///
  /// # Arguments
  /// - `builder` - Destination construction scope.
  ///
  /// # Returns
  /// The identity of the staged widget.
  ///
  /// # Errors
  /// Rejects invalid container distances before allocation.
  fn allocate(
    self: Box<Self>,
    builder: &mut UiBuilder<'_>,
  ) -> Result<WidgetId, UiError> {
    return Ok(builder.create(*self)?.id());
  }
}

/// References need no temporary heap allocation.
enum Source {
  /// Allocate the concrete widget once in the destination arena.
  Owned(Box<dyn OwnedChild>),
  /// Look up the allocation in this construction scope.
  Staged(WidgetId),
}

/// One child and its layout inputs, consumed when its parent is built.
///
/// Pass a widget or a same-scope [`WidgetId`] directly to
/// [`Column::with_child`] when no margin is needed.
pub struct Child {
  /// One-shot conversion preserving the concrete widget type in the arena.
  source: Source,
  /// Outside distances in logical pixels, zero by default.
  margin: Insets,
  /// Main-axis request, initially content-sized.
  size: Size,
}

impl Child {
  /// Describes an owned widget or a provisional child in the current mount.
  ///
  /// # Arguments
  /// - `child` - Widget to allocate or ID returned by [`UiBuilder::create`].
  ///
  /// # Returns
  /// A description ready to receive a margin.
  pub fn new(child: impl Into<Self>) -> Self {
    return child.into();
  }

  /// Sets the distances outside the child's bounds.
  ///
  /// # Arguments
  /// - `margin` - Finite, nonnegative logical pixels on each edge.
  ///
  /// # Returns
  /// The updated description. Construction validates all four distances.
  pub fn with_margin(mut self, margin: Insets) -> Self {
    self.margin = margin;
    return self;
  }

  /// Resolves this description without attaching it to a parent.
  ///
  /// # Arguments
  /// - `builder` - Exclusive construction scope for newly owned widgets.
  ///
  /// # Returns
  /// The candidate child ID, checked margin and main-axis request.
  ///
  /// # Errors
  /// Rejects invalid layout inputs or a malformed nested description.
  pub(super) fn resolve(
    self,
    builder: &mut UiBuilder<'_>,
  ) -> Result<(WidgetId, Insets, Size), UiError> {
    let margin = self.margin;
    Insets::new(margin.left, margin.top, margin.right, margin.bottom)?;

    match self.size {
      Size::Fixed(value) => validate_distance("fixed size", value)?,
      Size::Percent(value) if !(0.0..=1.0).contains(&value) => {
        return Err(UiError::invalid_layout("percentage", value));
      }
      Size::Grow(value) if !value.is_finite() || value <= 0.0 => {
        return Err(UiError::invalid_layout("grow weight", value));
      }
      _ => {}
    }

    let identity = match self.source {
      Source::Owned(widget) => widget.allocate(builder)?,
      Source::Staged(identity) => identity,
    };

    return Ok((identity, margin, self.size));
  }
}

impl<T: Widget> From<T> for Child {
  /// Defers allocation until the enclosing container is built.
  ///
  /// # Arguments
  /// - `widget` - Concrete widget transferred to this description.
  ///
  /// # Returns
  /// A content-sized child with no margins.
  fn from(widget: T) -> Self {
    return Self {
      source: Source::Owned(Box::new(widget)),
      margin: Insets::default(),
      size: Size::Content,
    };
  }
}

impl From<WidgetId> for Child {
  /// References an existing allocation without transferring ownership.
  ///
  /// # Arguments
  /// - `identity` - Provisional ID from the same construction scope.
  ///
  /// # Returns
  /// A content-sized reference with no margins.
  fn from(identity: WidgetId) -> Self {
    return Self {
      source: Source::Staged(identity),
      margin: Insets::default(),
      size: Size::Content,
    };
  }
}

/// Settings and pending children of either kind of container.
#[derive(Default)]
pub(super) struct Description {
  /// Last rectangle assigned to this widget, in logical pixels.
  bounds: Rect,
  /// Uniform inner distance in logical pixels.
  padding: f32,
  /// Gap between adjacent visible children in logical pixels.
  spacing: f32,
  /// Clip policy for descendants.
  overflow: Overflow,
  /// Children in insertion order, empty after staging.
  pub(super) children: Vec<Child>,
}

impl Description {
  /// Checks the container's own distances before allocating children.
  ///
  /// # Returns
  /// Success if padding and spacing are finite and nonnegative.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidLayout`] naming the invalid distance.
  pub(super) fn validate(&self) -> Result<(), UiError> {
    validate_distance("padding", self.padding)?;
    return validate_distance("spacing", self.spacing);
  }
}

impl Drop for Description {
  /// Drains unbuilt descendants iteratively, including on early rejection.
  ///
  /// # Panics
  /// Propagates application widget destructor panics.
  fn drop(&mut self) {
    while let Some(mut child) = self.children.pop() {
      if let Source::Owned(widget) = &mut child.source {
        if let Some(nested) = description(widget.as_mut()) {
          self.children.append(&mut nested.children);
        }
      }
    }
  }
}

/// Accesses the construction data of a built-in container.
///
/// # Arguments
/// - `widget` - Exclusive borrow of the concrete widget.
///
/// # Returns
/// Its description, or `None` for an application widget.
pub(super) fn description(widget: &mut dyn Any) -> Option<&mut Description> {
  if widget.is::<Row>() {
    return widget.downcast_mut::<Row>().map(|row| &mut row.description);
  }

  return widget
    .downcast_mut::<Column>()
    .map(|column| &mut column.description);
}

/// Restores a built-in container until its edited settings pass validation.
struct ContainerEdit<'edit, T: Widget> {
  /// Exclusive borrow of the mounted row or column.
  widget: &'edit mut T,
  /// Pre-edit settings and bounds, taken only after validation succeeds.
  original: Option<Description>,
}

impl<T: Widget> Drop for ContainerEdit<'_, T> {
  /// Restores the original description on rejection or callback unwind.
  ///
  /// # Panics
  /// Propagates panics from destructors of rejected child descriptions.
  fn drop(&mut self) {
    if let Some(original) = self.original.take() {
      if let Some(container) = description(self.widget) {
        *container = original;
      }
    }
  }
}

/// Edits a live widget without letting a replacement description bypass
/// construction checks or change the tree through a typed update.
///
/// # Arguments
/// - `widget` - Verified live widget, with its children owned by the tree.
/// - `identity` - Widget being edited, for an invalid attachment diagnostic.
/// - `edit` - Application callback reporting the work it invalidated.
///
/// # Returns
/// The callback's invalidation, upgraded for changed container distances.
///
/// # Errors
/// Restores the container on invalid distances or pending child descriptions.
///
/// # Panics
/// Propagates application callback or destructor panics.
pub(super) fn edit_widget<T: Widget>(
  widget: &mut T,
  identity: WidgetId,
  edit: impl FnOnce(&mut T) -> Invalidation,
) -> Result<Invalidation, UiError> {
  let Some(container) = description(widget) else {
    return Ok(edit(widget));
  };

  let original = Description {
    children: Vec::new(),
    ..*container
  };
  let mut guard = ContainerEdit {
    widget,
    original: Some(original),
  };

  let change = edit(guard.widget);
  let Some(container) = description(guard.widget) else {
    return Ok(change);
  };

  if !container.children.is_empty() {
    return Err(UiError::InvalidTree {
      operation: "update",
      identity,
      index: Some(0),
      reason: "attach new children through the context",
    });
  }

  container.validate().map_err(|error| {
    return error.at_layout_operation("update", Some(identity), None);
  })?;
  if guard.original.take().is_some_and(|original| {
    return container.padding != original.padding
      || container.spacing != original.spacing;
  }) {
    return Ok(Invalidation::Layout);
  }
  return Ok(change);
}

/// Gives rows and columns distinct handle types with identical builders.
macro_rules! define_container {
  ($name:ident, $summary:literal) => {
    #[doc = $summary]
    ///
    /// Mounting consumes the child descriptions. The context owns the
    /// links thereafter. The container contributes no content or draws.
    #[derive(Default)]
    pub struct $name {
      /// Construction inputs shared by both axes.
      description: Description,
    }

    impl $name {
      /// Creates an empty container with clipped overflow.
      ///
      /// # Returns
      /// A container with zero padding and spacing.
      pub fn new() -> Self {
        return Self::default();
      }

      /// Sets equal padding on all four edges.
      ///
      /// # Arguments
      /// - `padding` - Finite, nonnegative distance in logical pixels.
      ///
      /// # Returns
      /// The description with the requested padding, checked at construction.
      pub fn with_padding(mut self, padding: f32) -> Self {
        self.description.padding = padding;
        return self;
      }

      /// Sets the gap between adjacent visible children.
      ///
      /// # Arguments
      /// - `spacing` - Finite, nonnegative gap in logical pixels.
      ///
      /// # Returns
      /// The description with the requested spacing, checked at construction.
      pub fn with_spacing(mut self, spacing: f32) -> Self {
        self.description.spacing = spacing;
        return self;
      }

      /// Selects the clip applied to children.
      ///
      /// # Arguments
      /// - `overflow` - Whether to clip at this container's bounds.
      ///
      /// # Returns
      /// The updated description.
      pub fn with_overflow(mut self, overflow: Overflow) -> Self {
        self.description.overflow = overflow;
        return self;
      }

      /// Appends a child using its measured size.
      ///
      /// # Arguments
      /// - `child` - An owned widget, same-scope ID or [`Child`] description.
      ///
      /// # Returns
      /// The container with the new child last in sibling order.
      pub fn with_child(self, child: impl Into<Child>) -> Self {
        return self.with_sized_child(child, Size::Content);
      }

      /// Appends a child with an explicit main-axis size.
      ///
      /// # Arguments
      /// - `child` - An owned widget, same-scope ID or [`Child`] description.
      /// - `size` - Size request checked when the context builds the tree.
      ///
      /// # Returns
      /// The container with the new child last in sibling order.
      pub fn with_sized_child(
        mut self,
        child: impl Into<Child>,
        size: Size,
      ) -> Self {
        let mut child = child.into();
        child.size = size;
        self.description.children.push(child);
        return self;
      }
    }

    impl Widget for $name {
      /// Reads the last assigned rectangle.
      ///
      /// # Returns
      /// The stored bounds in logical pixels.
      fn bounds(&self) -> Rect {
        return self.description.bounds;
      }

      /// Stores the container rectangle.
      ///
      /// # Arguments
      /// - `bounds` - Assigned bounds in logical pixels.
      fn set_bounds(&mut self, bounds: Rect) {
        self.description.bounds = bounds;
      }

      /// Measures the container's own content independently of its children.
      ///
      /// # Arguments
      /// - `_constraints` - Unused limits because the container has no content.
      ///
      /// # Returns
      /// Zero extent. Tree layout accounts for children and decorations.
      fn measure(&self, _constraints: Constraints) -> Extent {
        return Extent::default();
      }

      /// Records an empty group before the children.
      ///
      /// # Arguments
      /// - `context` - Recording storage for this callback.
      ///
      /// # Returns
      /// The container's empty draw list.
      fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList {
        return context.draw_list().finish();
      }
    }
  };
}

define_container!(Row, "A horizontal container ordered left to right.");
define_container!(Column, "A vertical container ordered top to bottom.");
