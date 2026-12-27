//! Mounting, editing and removing the root widget of a [`UiContext`].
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
//! could also change layout. [`UiContext::remove`] drops the widget and
//! invalidates all copies of its handle, freeing the context for reuse.

use super::{
  arena::Arena,
  Invalidation,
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
      root: None,
    });
  }
}

/// Construction scope borrowed only during [`UiContext::mount_with`].
///
/// A single root needs no child registrations. Return the owned root
/// from the closure and ignore the builder argument.
pub struct UiBuilder<'build> {
  /// Storage reserved for this mount, inaccessible to other edits.
  arena: &'build mut Arena,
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
///   Constraints, Extent, Invalidation, Rect, UiContext, UiDrawList,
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
/// let (volume, ()) = interface.mount_with(|_| Ok((Volume::default(), ())))?;
/// let handle: WidgetHandle<Volume> = volume;
/// interface.update(handle, |slider| {
///   slider.value = 0.75;
///   return Invalidation::Paint;
/// })?;
/// interface.remove(volume.id())?;
/// # return Ok(());
/// # }
/// ```
pub struct UiContext {
  /// Central owner of widget storage and generational identities.
  arena: Arena,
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

  /// Installs the root returned by a successful construction closure.
  ///
  /// # Arguments
  /// - `build` - Constructs the widget and a value to return alongside its
  ///   handle. Use `()` when the caller needs only the root.
  ///
  /// # Returns
  /// The typed root handle and the closure's additional value.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidTree`] before calling `build` if a root is
  /// already live. A closure error propagates without publishing a root.
  pub fn mount_with<T: Widget, R>(
    &mut self,
    build: impl FnOnce(&mut UiBuilder<'_>) -> Result<(T, R), UiError>,
  ) -> Result<(WidgetHandle<T>, R), UiError> {
    if self.root.is_some() {
      return Err(UiError::InvalidTree {
        operation: "mount",
        reason: "remove the existing root before mounting a new one",
      });
    }

    let mut builder = UiBuilder {
      arena: &mut self.arena,
    };
    let (widget, value) = build(&mut builder)?;

    let handle = builder.arena.insert(widget);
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
  pub fn update<T: Widget>(
    &mut self,
    handle: WidgetHandle<T>,
    edit: impl FnOnce(&mut T) -> Invalidation,
  ) -> Result<(), UiError> {
    return self.arena.update_widget(handle, edit);
  }

  /// Removes the live root and invalidates its handles.
  ///
  /// # Arguments
  /// - `identity` - Root ID obtained from [`WidgetHandle::id`].
  ///
  /// # Returns
  /// Success once the widget has been released and a new mount is possible.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] for a foreign or expired identity.
  ///
  /// # Panics
  /// Propagates a panic from the widget's destructor. The old handle has
  /// already expired and the context can accept a new root.
  pub fn remove(&mut self, identity: WidgetId) -> Result<(), UiError> {
    let removed = self.arena.remove(identity)?;
    self.root = None;
    drop(removed);

    return Ok(());
  }
}
