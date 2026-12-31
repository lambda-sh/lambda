//! Private allocation and attachment for a single construction scope.

use std::{
  collections::HashMap,
  mem,
};

use super::{
  arena::Arena,
  container::description,
  Child,
  Insets,
  Size,
  UiError,
  Widget,
  WidgetHandle,
  WidgetId,
};

/// Tree state keyed by the complete identity, separate from widget storage.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Node {
  /// Absent for the root and during construction before attachment.
  pub(super) parent: Option<WidgetId>,
  /// Direct children in sibling order.
  pub(super) children: Vec<WidgetId>,
  /// Distances outside this child in logical pixels.
  pub(super) margin: Insets,
  /// Request along the main axis of the current parent.
  pub(super) size: Size,
  /// Locally hidden branches take no layout space or input.
  pub(super) hidden: bool,
  /// Locally disabled branches retain geometry but reject input.
  pub(super) disabled: bool,
}

/// Scope borrowed during [`mount_with`](super::UiContext::mount_with).
///
/// Create each control that needs a handle once, then use its ID exactly
/// once as a child. Return the owned root and any handles to keep. A
/// failed mount expires every provisional handle, including escaped copies.
pub struct UiBuilder<'build> {
  /// Exclusively borrowed so provisional widgets cannot be edited.
  arena: &'build mut Arena,
  /// Every allocation owned by this scope until publication.
  nodes: HashMap<WidgetId, Node>,
  /// Parents awaiting child resolution, processed without recursion.
  pending: Vec<(WidgetId, Vec<Child>)>,
}

impl<'build> UiBuilder<'build> {
  /// Starts an isolated construction scope.
  ///
  /// # Arguments
  /// - `arena` - Context storage reserved for this build.
  ///
  /// # Returns
  /// An empty staging area with no access to existing links.
  pub(super) fn new(arena: &'build mut Arena) -> Self {
    return Self {
      arena,
      nodes: HashMap::new(),
      pending: Vec::new(),
    };
  }

  /// Allocates a widget without attaching it to a parent.
  ///
  /// # Arguments
  /// - `widget` - Owned control or nested container description.
  ///
  /// # Returns
  /// A provisional typed handle. Pass its [`WidgetHandle::id`] to a
  /// parent in this scope. The handle becomes live on successful mount.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidLayout`] for invalid padding or spacing.
  /// Child references and size requests are checked after the build.
  pub fn create<T: Widget>(
    &mut self,
    mut widget: T,
  ) -> Result<WidgetHandle<T>, UiError> {
    let children = match description(&mut widget) {
      Some(container) => {
        container.validate().map_err(|error| {
          return error.at_layout_operation("create", None, None);
        })?;
        mem::take(&mut container.children)
      }
      None => Vec::new(),
    };

    let handle = self.arena.insert(widget);
    self.nodes.insert(handle.id(), Node::default());
    if !children.is_empty() {
      self.pending.push((handle.id(), children));
    }

    return Ok(handle);
  }

  /// Checks every edge before releasing ownership of the staged tree.
  ///
  /// # Arguments
  /// - `root` - Fresh allocation returned for the owned root description.
  ///
  /// # Returns
  /// The complete ordered tree, ready to publish in one operation.
  ///
  /// # Errors
  /// Rejects foreign or expired references, invalid layout settings,
  /// multiple parents, cycles and unreachable allocations.
  pub(super) fn finish(
    mut self,
    root: WidgetId,
  ) -> Result<HashMap<WidgetId, Node>, UiError> {
    while let Some((parent, children)) = self.pending.pop() {
      let mut ordered = Vec::with_capacity(children.len());
      for (index, child) in children.into_iter().enumerate() {
        let (identity, margin, size) =
          child.resolve(&mut self).map_err(|error| {
            return error.at_layout_operation(
              "attach",
              Some(parent),
              Some(index),
            );
          })?;
        let node =
          self
            .nodes
            .get_mut(&identity)
            .ok_or(UiError::InvalidHandle {
              operation: "attach",
              identity,
              reason: "use a child created in this construction scope",
            })?;

        if identity == root || node.parent.is_some() {
          return Err(UiError::InvalidTree {
            operation: "attach",
            identity,
            index: Some(index),
            reason:
              "the root cannot be a child and each child needs one parent",
          });
        }

        node.parent = Some(parent);
        node.margin = margin;
        node.size = size;
        ordered.push(identity);
      }

      if let Some(node) = self.nodes.get_mut(&parent) {
        node.children = ordered;
      }
    }

    // No edge enters the root and every other node has at most one
    // incoming edge. A cycle can therefore only exist outside this walk.
    let mut remaining = vec![root];
    let mut reached = 0;
    while let Some(identity) = remaining.pop() {
      let node = self.nodes.get(&identity).ok_or(UiError::InvalidHandle {
        operation: "mount",
        identity,
        reason: "missing staged widget",
      })?;
      remaining.extend_from_slice(&node.children);
      reached += 1;
    }

    if reached != self.nodes.len() {
      let orphan = self
        .nodes
        .iter()
        .find(|(identity, node)| **identity != root && node.parent.is_none());
      return Err(UiError::InvalidTree {
        operation: "mount",
        identity: orphan.map_or(root, |(identity, _)| *identity),
        index: None,
        reason: if orphan.is_some() {
          "attach every created widget to the tree"
        } else {
          "remove the cycle disconnected from the root"
        },
      });
    }

    return Ok(mem::take(&mut self.nodes));
  }
}

impl Drop for UiBuilder<'_> {
  /// Retires allocations left behind by a failed or unwinding build.
  ///
  /// # Panics
  /// Propagates a panic from an application widget's destructor.
  fn drop(&mut self) {
    self.arena.release_all(self.nodes.keys().copied());
  }
}

#[cfg(test)]
mod tests {
  use std::panic::{
    catch_unwind,
    AssertUnwindSafe,
  };

  use super::*;
  use crate::ui::{
    test_widgets::{
      Heading,
      Slider,
    },
    Column,
    Constraints,
    Extent,
    Invalidation,
    Overflow,
    Row,
    UiContext,
    UiRecorder,
  };

  /// Owned descriptions and earlier allocations keep their declared order,
  /// margins and size even when allocated in a different order. Read the
  /// mounted widgets through the arena and record them in sibling order.
  ///
  /// # Panics
  /// Fails if any attachment, setting or ordered child differs.
  #[test]
  fn mixed_children_keep_layout_inputs_and_sibling_order() {
    let mut context = UiContext::builder().build().unwrap();
    let margin = Insets::uniform(2.0).unwrap();
    let (root, volume) = context
      .mount_with(|builder| {
        let volume = builder.create(Slider::default())?;
        let row = Row::new()
          .with_overflow(Overflow::Visible)
          .with_child(Heading::default())
          .with_sized_child(
            Child::new(volume.id()).with_margin(margin),
            Size::Grow(2.0),
          );
        let row = builder.create(row)?;
        return Ok((Column::new().with_child(row.id()), volume));
      })
      .unwrap();

    let row = context.nodes[&root.id()].children[0];
    let children = &context.nodes[&row].children;
    assert_eq!(context.nodes.len(), 4);
    assert_eq!(context.nodes[&row].parent, Some(root.id()));
    assert_eq!(children.len(), 2);
    assert_eq!(context.nodes[&children[0]].size, Size::Content);
    assert_eq!(children[1], volume.id());

    let slider = &context.nodes[&volume.id()];
    assert_eq!(slider.parent, Some(row));
    assert_eq!(slider.margin, margin);
    assert_eq!(slider.size, Size::Grow(2.0));

    let mut recorder = UiRecorder::new().unwrap();
    for (identity, width, height, draws) in [
      (root.id(), 0.0, 0.0, 0),
      (row, 0.0, 0.0, 0),
      (children[0], 120.0, 20.0, 0),
      (children[1], 160.0, 12.0, 2),
    ] {
      let widget = context.arena.widget(identity).unwrap();
      assert_eq!(
        widget.measure(Constraints::default()),
        Extent { width, height }
      );
      assert_eq!(recorder.record(widget).unwrap().len(), draws);
    }
  }

  /// Attachments must form a single tree. Even a closure that fails after
  /// allocating two controls must leave neither allocation accessible.
  ///
  /// # Panics
  /// Fails if any invalid build publishes state or prevents a fresh mount.
  #[test]
  fn failed_mounts_expire_all_copies_before_retry() {
    let mut context = UiContext::builder().build().unwrap();
    let mut escaped = Vec::new();

    for count in 0..=2 {
      let failed = context.mount_with(|builder| {
        let volume = builder.create(Slider::default())?;
        let heading = builder.create(Heading::default())?;
        escaped.push((volume, heading));

        if count == 1 {
          return Err(UiError::invalid_layout("test", -1.0));
        }

        let mut root = Column::new().with_child(heading.id());
        for _ in 0..count {
          root = root.with_child(volume.id());
        }
        return Ok((root, ()));
      });

      let error = failed.unwrap_err();
      match count {
        0 => assert!(matches!(error, UiError::InvalidTree { index: None, .. })),
        1 => assert!(matches!(
          error,
          UiError::InvalidLayout { field: "test", .. }
        )),
        _ => {
          assert!(matches!(error, UiError::InvalidTree { index: Some(2), .. }))
        }
      }
      assert!(context.nodes.is_empty());
      assert_eq!(context.arena.live_count(), 0);
    }

    let (root, ()) = context
      .mount_with(|_| {
        return Ok((
          Column::new()
            .with_child(Slider::default())
            .with_child(Heading::default()),
          (),
        ));
      })
      .unwrap();

    for (volume, heading) in escaped {
      assert!(context.update(volume, |_| panic!("stale volume")).is_err());
      assert!(context
        .update(heading, |_| panic!("stale heading"))
        .is_err());
    }

    context.remove(root.id()).unwrap();
  }

  /// A cycle disconnected from the root has one parent per node but must
  /// still fail reachability. Only private access can forge the back edge.
  ///
  /// # Panics
  /// Fails if cyclic slots survive or if the next tree cannot mount.
  #[test]
  fn disconnected_cycle_cannot_escape_validation() {
    let mut context = UiContext::builder().build().unwrap();
    let mut escaped = None;
    let failed = context.mount_with(|builder| {
      let first = builder.create(Row::new())?;
      let second = builder.create(Column::new().with_child(first.id()))?;
      builder.pending.push((first.id(), vec![second.id().into()]));
      escaped = Some(second);
      return Ok((Row::new(), ()));
    });

    assert!(matches!(failed, Err(UiError::InvalidTree { .. })));
    assert!(failed.unwrap_err().to_string().contains("cycle"));
    assert!(context.nodes.is_empty());
    assert_eq!(context.arena.live_count(), 0);
    assert!(context.remove(escaped.unwrap().id()).is_err());
    context.mount_with(|_| Ok((Row::new(), ()))).unwrap();
  }

  /// Nested settings are validated before publishing any sibling.
  ///
  /// # Panics
  /// Fails if a malformed layout reaches the live tree.
  #[test]
  fn invalid_nested_inputs_abort_the_build() {
    let mut context = UiContext::builder().build().unwrap();
    let invalid = Row::new().with_padding(-1.0);
    assert_eq!(
      context.mount_with(|_| Ok((invalid, ()))).unwrap_err(),
      UiError::InvalidLayout {
        operation: "create",
        identity: None,
        index: None,
        field: "padding",
        value: -1.0,
      }
    );

    for invalid in [
      Row::new().with_padding(-1.0),
      Row::new().with_spacing(f32::NAN),
      Row::new()
        .with_sized_child(Heading::default(), Size::Fixed(f32::INFINITY)),
      Row::new().with_sized_child(Heading::default(), Size::Percent(1.1)),
      Row::new().with_sized_child(Heading::default(), Size::Grow(0.0)),
      Row::new().with_child(Child::new(Slider::default()).with_margin(
        Insets {
          bottom: -1.0,
          ..Insets::default()
        },
      )),
    ] {
      let failed =
        context.mount_with(|_| Ok((Column::new().with_child(invalid), ())));
      let error = failed.unwrap_err();
      let UiError::InvalidLayout { field, .. } = error else {
        panic!("unexpected layout error {error}");
      };
      assert!(error.to_string().contains(field));
      assert!(context.nodes.is_empty());
    }
  }

  /// Discarding a deep owned branch uses bounded stack space whether it is
  /// still under the root, after a bad sibling or waiting in the builder.
  ///
  /// # Panics
  /// Fails if a rejected tree publishes widgets or prevents a retry.
  #[test]
  fn rejected_deep_descriptions_are_dropped_iteratively() {
    let mut context = UiContext::builder().build().unwrap();
    for case in 0..3 {
      let mut branch = Column::new();
      for _ in 0..if cfg!(miri) { 16 } else { 20_000 } {
        branch = Column::new().with_child(Row::new().with_child(branch));
      }

      let result = context.mount_with(|builder| {
        let invalid = Row::new().with_padding(-1.0);
        let root = match case {
          0 => invalid.with_child(branch),
          1 => Row::new().with_child(invalid).with_child(branch),
          _ => {
            builder.create(branch)?;
            invalid
          }
        };
        return Ok((root, ()));
      });

      assert!(matches!(result, Err(UiError::InvalidLayout { .. })));
      assert_eq!(context.arena.live_count(), 0);
      assert!(context.nodes.is_empty());
    }
    context.mount_with(|_| Ok((Row::new(), ()))).unwrap();
  }

  /// Unwinding the construction closure also releases provisional slots.
  ///
  /// # Panics
  /// Fails if the simulated application panic leaves a usable handle.
  #[test]
  fn unwinding_does_not_leak_an_allocation() {
    let mut context = UiContext::builder().build().unwrap();
    let mut escaped = None;
    let result = catch_unwind(AssertUnwindSafe(|| {
      context.mount_with::<Column, ()>(|builder| {
        escaped = Some(builder.create(Slider::default())?);
        panic!("application stopped building");
      })
    }));

    assert!(result.is_err());
    assert!(matches!(
      context.update(escaped.unwrap(), |_| Invalidation::Paint),
      Err(UiError::InvalidHandle { .. })
    ));
  }
}
