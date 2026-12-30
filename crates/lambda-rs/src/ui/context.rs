//! Ownership and typed access for a mounted widget tree.
//!
//! A new context starts empty. [`UiContext::mount_with`] gives the
//! construction closure a [`UiBuilder`] for the duration of the call.
//! If construction succeeds, the context takes ownership of the widget
//! and returns a typed [`WidgetHandle`]. A failed build leaves the
//! context empty. An occupied context rejects a second mount before the
//! construction closure runs.
//!
//! [`UiContext::update`] lends the concrete widget to an edit closure.
//! The closure reports whether the change affects appearance alone or
//! could also change layout. Removing the root frees the context for reuse.

use std::collections::HashMap;

use super::{
  arena::Arena,
  builder::Node,
  Invalidation,
  UiBuilder,
  UiError,
  Widget,
  WidgetHandle,
  WidgetId,
};

/// Creates an independent UI owner without a window or GPU.
///
/// Obtain a builder with [`UiContext::builder`].
pub struct UiContextBuilder {}

impl UiContextBuilder {
  /// Builds an empty context on the calling thread.
  ///
  /// # Returns
  /// A new owner with room for one root.
  ///
  /// # Errors
  /// Returns [`UiError::IdentityExhausted`] if no unique owner remains.
  pub fn build(self) -> Result<UiContext, UiError> {
    return Ok(UiContext {
      arena: Arena::new()?,
      nodes: HashMap::new(),
      root: None,
    });
  }
}

/// Owns widgets for one interface on the thread that created it.
///
/// Create an empty context with [`UiContext::builder`] and mount one root
/// with [`mount_with`](Self::mount_with). Keep the returned [`WidgetHandle`]
/// to [edit the widget](Self::update) without borrowing the context
/// between edits. To replace the root, [remove it](Self::remove) first.
/// All copies of its handle then expire.
///
/// # Example
///
/// Changing the volume alters the width of the fill inside the track.
/// The track still measures 120 by 12 logical pixels, so the edit requests
/// [`Invalidation::Paint`]. A change to the track's preferred size would
/// request [`Invalidation::Layout`].
///
/// ```
/// use lambda::ui::{
///   Column, Constraints, Extent, Invalidation, Rect, UiContext, UiDrawList,
///   UiError, UiRenderContext, Widget, WidgetHandle,
/// };
///
/// #[derive(Default)]
/// struct Volume {
///   bounds: Rect,
///   value: f32,
/// }
///
/// impl Widget for Volume {
///   fn bounds(&self) -> Rect {
///     return self.bounds;
///   }
///
///   fn set_bounds(&mut self, bounds: Rect) {
///     self.bounds = bounds;
///   }
///
///   fn measure(&self, _constraints: Constraints) -> Extent {
///     return Extent { width: 120.0, height: 12.0 };
///   }
///
///   fn render(&self, context: &mut UiRenderContext<'_>) -> UiDrawList {
///     let mut draws = context.draw_list();
///     let fill = Rect {
///       width: self.bounds.width * self.value,
///       ..self.bounds
///     };
///     draws.fill_rect(fill, [1.0; 4]);
///     return draws.finish();
///   }
/// }
///
/// # fn main() -> Result<(), UiError> {
/// let mut interface = UiContext::builder().build()?;
/// let (menu, volume) = interface.mount_with(|builder| {
///   let volume = builder.create(Volume::default())?;
///   let menu = Column::new().with_padding(24.0).with_child(volume.id());
///   return Ok((menu, volume));
/// })?;
/// let handle: WidgetHandle<Volume> = volume;
/// interface.update(handle, |slider| {
///   slider.value = 0.75;
///   return Invalidation::Paint;
/// })?;
/// interface.remove(menu.id())?;
/// # return Ok(());
/// # }
/// ```
pub struct UiContext {
  /// Central owner of widget storage and generational identities.
  pub(super) arena: Arena,
  /// Only published nodes, keyed by owner, slot and generation.
  pub(super) nodes: HashMap<WidgetId, Node>,
  /// The live root, or `None` before mounting and after removal.
  root: Option<WidgetId>,
}

impl UiContext {
  /// Starts construction of a standalone interface.
  ///
  /// # Returns
  /// A builder with the default configuration.
  pub fn builder() -> UiContextBuilder {
    return UiContextBuilder {};
  }

  /// Mounts one complete tree or leaves the context empty.
  ///
  /// # Arguments
  /// - `build` - Returns an owned root and a value such as a child handle.
  ///   Use `()` when the caller needs only the root.
  ///
  /// # Returns
  /// The typed root handle and the closure's additional value.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidTree`] before calling `build` if a root is
  /// already live or after construction for a duplicate, cycle or orphan.
  /// Rejects stale or foreign IDs with [`UiError::InvalidHandle`]. Layout
  /// and closure errors propagate. Every failure expires provisional IDs.
  ///
  /// # Panics
  /// Propagates panics from `build` or widget destructors during cleanup.
  pub fn mount_with<T: Widget, R>(
    &mut self,
    build: impl FnOnce(&mut UiBuilder<'_>) -> Result<(T, R), UiError>,
  ) -> Result<(WidgetHandle<T>, R), UiError> {
    if let Some(identity) = self.root {
      return Err(UiError::InvalidTree {
        operation: "mount",
        identity,
        index: None,
        reason: "remove the existing root before mounting a new one",
      });
    }

    let mut builder = UiBuilder::new(&mut self.arena);
    let (widget, value) = build(&mut builder)?;
    let handle = builder.create(widget)?;

    self.nodes = builder.finish(handle.id())?;
    self.root = Some(handle.id());

    return Ok((handle, value));
  }

  /// Edits a live widget through its original concrete type.
  ///
  /// A heading handle cannot be used in place of a slider handle.
  ///
  /// ```compile_fail,E0308
  /// use lambda::ui::{Widget, WidgetHandle};
  ///
  /// fn adjust<Slider: Widget>(_slider: WidgetHandle<Slider>) {}
  ///
  /// fn wrong_control<Heading: Widget, Slider: Widget>(
  ///   heading: WidgetHandle<Heading>,
  /// ) {
  ///   adjust::<Slider>(heading);
  /// }
  /// ```
  ///
  /// # Arguments
  /// - `handle` - Typed identity issued by this context.
  /// - `edit` - Temporarily borrows the widget and reports whether its
  ///   measurements could change. Prefer [`Invalidation::Layout`] if unsure.
  ///
  /// # Returns
  /// Success after the edit runs once and records its invalidation.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] before invoking `edit` for a foreign,
  /// stale or incorrectly typed handle.
  /// Returns [`UiError::InvalidLayout`] for invalid container distances or
  /// [`UiError::InvalidTree`] if the edit supplies child descriptions.
  ///
  /// # Panics
  /// Propagates application callback or destructor panics.
  pub fn update<T: Widget>(
    &mut self,
    handle: WidgetHandle<T>,
    edit: impl FnOnce(&mut T) -> Invalidation,
  ) -> Result<(), UiError> {
    return self.arena.update_widget(handle, edit);
  }

  /// Removes a widget and every descendant, invalidating their handles.
  ///
  /// # Arguments
  /// - `identity` - Live ID obtained from [`WidgetHandle::id`].
  ///
  /// # Returns
  /// Success after release. Removing the root permits a new mount.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] for a foreign or expired identity.
  ///
  /// # Panics
  /// Propagates a destructor panic after retiring the subtree.
  pub fn remove(&mut self, identity: WidgetId) -> Result<(), UiError> {
    let node = self.nodes.get(&identity).ok_or(UiError::InvalidHandle {
      operation: "remove",
      identity,
      reason: "use a live widget in this context",
    })?;

    if let Some(parent) = node.parent {
      if let Some(node) = self.nodes.get_mut(&parent) {
        node.children.retain(|child| *child != identity);
      }
    } else {
      self.root = None;
    }

    let mut retired = vec![identity];
    let mut index = 0;
    while index < retired.len() {
      if let Some(node) = self.nodes.remove(&retired[index]) {
        retired.extend(node.children);
      }
      index += 1;
    }
    self.arena.release_all(retired.into_iter());

    return Ok(());
  }
}
