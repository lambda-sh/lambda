//! Ordered edits to the retained tree.
//!
//! New allocations stay provisional while a batch checks each request
//! against the preceding ones. Appends accumulate separately from live
//! siblings until an indexed edit requires a private copy of their order.
//! A rejected batch discards the changes and releases its allocations.
//! Single calls on the context use the same path as multi-edit batches.

use std::{
  collections::{
    hash_map::Entry,
    HashMap,
    HashSet,
  },
  mem,
};

use super::{
  builder::Node,
  UiBuilder,
  UiContext,
  UiError,
  Widget,
  WidgetHandle,
  WidgetId,
};

/// Destination resolved at the insertion's position in the batch.
enum Placement {
  /// Insert immediately before this non-root sibling.
  Before(WidgetId),
  /// Append to the direct children of this parent.
  End(WidgetId),
}

/// One owned request, evaluated against the prospective hierarchy.
enum Edit {
  /// Attach an independently checked subtree.
  Insert {
    /// Anchor or parent in the prospective tree.
    placement: Placement,
    /// Provisional handle of the new subtree's root.
    identity: WidgetId,
    /// Owned links, still inaccessible to earlier requests.
    nodes: HashMap<WidgetId, Node>,
  },
  /// Change a parent or reorder siblings without replacing any widget.
  Move {
    /// Non-root widget carrying its descendants.
    identity: WidgetId,
    /// Destination outside the moving subtree.
    parent: WidgetId,
    /// Zero-based position after detachment.
    index: usize,
  },
  /// Retire this widget and its current descendants.
  Remove(WidgetId),
  /// Set local visibility without overriding descendants' own flags.
  Visibility {
    /// Root of the affected branch.
    identity: WidgetId,
    /// False excludes the branch from layout and input.
    visible: bool,
  },
  /// Set local input eligibility without changing geometry.
  Enablement {
    /// Root of the affected branch.
    identity: WidgetId,
    /// False disables the branch even if descendants remain enabled.
    enabled: bool,
  },
}

/// A private transaction. Only commit can publish links or retire live IDs.
struct Batch<'tree> {
  /// Exclusive owner of the published tree and provisional allocations.
  context: &'tree mut UiContext,
  /// Requests in submission order.
  queue: Vec<Edit>,
  /// All new slots to retire if any request fails.
  provisional: Vec<WidgetId>,
  /// New nodes and edits. For live nodes, `children` holds only appends
  /// unless `reordered` marks it as a complete replacement.
  changed: HashMap<WidgetId, Node>,
  /// Live parents with a complete private sibling list.
  reordered: HashSet<WidgetId>,
  /// IDs already removed in the prospective tree.
  removed: HashSet<WidgetId>,
  /// Branches whose layout inputs change on success.
  layout: HashSet<WidgetId>,
}

impl<'tree> Batch<'tree> {
  /// Begins a batch without copying the live tree.
  ///
  /// # Arguments
  /// - `context` - Owner borrowed until commit or rollback.
  ///
  /// # Returns
  /// An empty batch.
  fn new(context: &'tree mut UiContext) -> Self {
    return Self {
      context,
      queue: Vec::new(),
      provisional: Vec::new(),
      changed: HashMap::new(),
      reordered: HashSet::new(),
      removed: HashSet::new(),
      layout: HashSet::new(),
    };
  }

  /// Stages a complete description for an ordered insertion.
  ///
  /// # Arguments
  /// - `placement` - Parent or sibling to resolve during validation.
  /// - `widget` - Owned widget or nested description.
  ///
  /// # Returns
  /// A provisional handle usable in later requests in this batch.
  ///
  /// # Errors
  /// Propagates construction errors without publishing new widgets.
  ///
  /// # Panics
  /// Propagates a destructor panic during cleanup.
  fn insert<T: Widget>(
    &mut self,
    placement: Placement,
    widget: T,
  ) -> Result<WidgetHandle<T>, UiError> {
    let mut builder = UiBuilder::new(&mut self.context.arena);
    let handle = builder.create(widget)?;
    let nodes = builder.finish(handle.id())?;

    self.provisional.extend(nodes.keys().copied());
    self.queue.push(Edit::Insert {
      placement,
      identity: handle.id(),
      nodes,
    });
    return Ok(handle);
  }

  /// Reads prospective node metadata. Use `children` for the sibling list.
  ///
  /// # Arguments
  /// - `identity` - Full identity, including the generation.
  /// - `operation` - Operation to name in a lookup failure.
  ///
  /// # Returns
  /// The prospective node or the original if unchanged.
  ///
  /// # Errors
  /// Rejects foreign, missing, stale or already removed identities.
  fn node(
    &self,
    identity: WidgetId,
    operation: &'static str,
  ) -> Result<&Node, UiError> {
    let error = UiError::InvalidHandle {
      operation,
      identity,
      reason: "use a live widget in this context",
    };
    if self.removed.contains(&identity) {
      return Err(error);
    }

    return self
      .changed
      .get(&identity)
      .or_else(|| self.context.nodes.get(&identity))
      .ok_or(error);
  }

  /// Stages node metadata without copying any existing children.
  ///
  /// # Arguments
  /// - `identity` - Widget to edit.
  /// - `operation` - Operation for the diagnostic.
  ///
  /// # Returns
  /// An exclusive borrow of the private copy.
  ///
  /// # Errors
  /// Rejects foreign, stale or removed identities before any mutation.
  fn change(
    &mut self,
    identity: WidgetId,
    operation: &'static str,
  ) -> Result<&mut Node, UiError> {
    let error = UiError::InvalidHandle {
      operation,
      identity,
      reason: "use a live widget in this context",
    };
    if self.removed.contains(&identity) {
      return Err(error);
    }

    return Ok(match self.changed.entry(identity) {
      Entry::Occupied(entry) => entry.into_mut(),
      Entry::Vacant(entry) => {
        let original = self.context.nodes.get(&identity).ok_or(error)?;
        entry.insert(Node {
          children: Vec::new(),
          ..*original
        })
      }
    });
  }

  /// Visits the complete prospective child list without allocating.
  ///
  /// # Arguments
  /// - `parent` - Parent whose ordered children are needed.
  /// - `operation` - Operation for the diagnostic.
  ///
  /// # Returns
  /// Unchanged siblings followed by appends, or the replacement order.
  ///
  /// # Errors
  /// Rejects missing, foreign, stale or removed parents.
  fn children(
    &self,
    parent: WidgetId,
    operation: &'static str,
  ) -> Result<impl Iterator<Item = WidgetId> + '_, UiError> {
    let node = self.node(parent, operation)?;
    let mut prefix = &[][..];
    if self.changed.contains_key(&parent) && !self.reordered.contains(&parent) {
      if let Some(original) = self.context.nodes.get(&parent) {
        prefix = &original.children;
      }
    }
    return Ok(prefix.iter().chain(&node.children).copied());
  }

  /// Materializes the sibling order once for positional edits.
  ///
  /// # Arguments
  /// - `parent` - Parent being reordered.
  /// - `operation` - Operation for the diagnostic.
  ///
  /// # Returns
  /// Private siblings including all preceding appends.
  ///
  /// # Errors
  /// Rejects missing, foreign, stale or removed parents.
  fn reorder(
    &mut self,
    parent: WidgetId,
    operation: &'static str,
  ) -> Result<&mut Vec<WidgetId>, UiError> {
    let replacement = if self.context.nodes.contains_key(&parent)
      && !self.reordered.contains(&parent)
    {
      let order = self.children(parent, operation)?.collect();
      self.reordered.insert(parent);
      Some(order)
    } else {
      None
    };

    let children = &mut self.change(parent, operation)?.children;
    if let Some(order) = replacement {
      *children = order;
    }
    return Ok(children);
  }

  /// Finds the current parent and position of a non-root node.
  ///
  /// # Arguments
  /// - `identity` - Widget that must have a parent.
  /// - `operation` - Operation for the diagnostic.
  ///
  /// # Returns
  /// Parent and zero-based sibling index before detachment.
  ///
  /// # Errors
  /// Rejects invalid IDs, root anchors and missing parent links.
  fn position(
    &self,
    identity: WidgetId,
    operation: &'static str,
  ) -> Result<(WidgetId, usize), UiError> {
    let error = UiError::InvalidTree {
      operation,
      identity,
      index: None,
      reason: "choose a non-root widget attached to a parent",
    };
    let parent = self.node(identity, operation)?.parent.ok_or(error)?;
    let index = self
      .children(parent, operation)?
      .position(|child| child == identity)
      .ok_or(error)?;
    return Ok((parent, index));
  }

  /// Attaches an unlinked subtree at a checked destination.
  ///
  /// # Arguments
  /// - `identity` - Detached or newly allocated subtree root.
  /// - `parent` - Prospective parent outside that subtree.
  /// - `index` - Position after detachment, or `None` to append.
  /// - `operation` - Operation for the diagnostic.
  ///
  /// # Returns
  /// Success after staging both directions of the link.
  ///
  /// # Errors
  /// Rejects invalid identities and indices beyond the end.
  fn attach(
    &mut self,
    identity: WidgetId,
    parent: WidgetId,
    index: Option<usize>,
    operation: &'static str,
  ) -> Result<(), UiError> {
    if let Some(index) = index {
      let children = self.reorder(parent, operation)?;
      if index > children.len() {
        return Err(UiError::InvalidTree {
          operation,
          identity: parent,
          index: Some(index),
          reason: "index exceeds the child count after detachment",
        });
      }
      children.insert(index, identity);
    } else {
      self.change(parent, operation)?.children.push(identity);
    }

    self.change(identity, operation)?.parent = Some(parent);
    self.layout.insert(parent);
    return Ok(());
  }

  /// Validates and stages one request without touching live links.
  ///
  /// # Arguments
  /// - `edit` - Next owned request in submission order.
  ///
  /// # Returns
  /// Success after all prospective links and flags reflect the request.
  ///
  /// # Errors
  /// Rejects invalid references, root moves, cycles and invalid positions.
  fn stage(&mut self, edit: Edit) -> Result<(), UiError> {
    match edit {
      Edit::Insert {
        placement,
        identity,
        nodes,
      } => {
        let (parent, index, operation) = match placement {
          Placement::Before(anchor) => {
            let (parent, index) = self.position(anchor, "insert_before")?;
            (parent, Some(index), "insert_before")
          }
          Placement::End(parent) => {
            self.node(parent, "add_child")?;
            (parent, None, "add_child")
          }
        };

        self.changed.extend(nodes);
        self.attach(identity, parent, index, operation)?;
      }
      Edit::Move {
        identity,
        parent,
        index,
      } => {
        let (previous, position) = self.position(identity, "move_child")?;
        let mut ancestor = Some(parent);
        while let Some(candidate) = ancestor {
          if candidate == identity {
            return Err(UiError::InvalidTree {
              operation: "move_child",
              identity,
              index: Some(index),
              reason: "cannot move a widget under itself or a descendant",
            });
          }
          ancestor = self.node(candidate, "move_child")?.parent;
        }

        self.reorder(previous, "move_child")?.remove(position);
        self.layout.insert(previous);
        self.attach(identity, parent, Some(index), "move_child")?;
      }
      Edit::Remove(identity) => {
        if self.node(identity, "remove")?.parent.is_some() {
          let (parent, index) = self.position(identity, "remove")?;
          self.reorder(parent, "remove")?.remove(index);
          self.layout.insert(parent);
        }

        let mut pending = vec![identity];
        while let Some(current) = pending.pop() {
          pending.extend(self.children(current, "remove")?);
          self.removed.insert(current);
        }
      }
      Edit::Visibility { identity, visible } => {
        let hidden = !visible;
        if self.node(identity, "set_visible")?.hidden != hidden {
          self.change(identity, "set_visible")?.hidden = hidden;
          self.layout.insert(identity);
        }
      }
      Edit::Enablement { identity, enabled } => {
        let disabled = !enabled;
        if self.node(identity, "set_enabled")?.disabled != disabled {
          self.change(identity, "set_enabled")?.disabled = disabled;
        }
      }
    }
    return Ok(());
  }

  /// Publishes all validated changes and expires every removed handle.
  ///
  /// # Returns
  /// Success after replacing links and dropping retired widgets.
  ///
  /// # Errors
  /// The first invalid request discards the batch and its provisional IDs.
  ///
  /// # Panics
  /// Propagates panics from focus eligibility checks or widget destructors.
  fn commit(mut self) -> Result<(), UiError> {
    for edit in mem::take(&mut self.queue) {
      self.stage(edit)?;
    }

    // Adding widgets cannot disqualify a previous focus target. Walk the
    // old tree only if a live branch moved, disappeared or lost eligibility.
    let needs_repair = !self.removed.is_empty()
      || self.changed.iter().any(|(identity, node)| {
        return self.context.nodes.get(identity).is_some_and(|old| {
          return old.parent != node.parent
            || (!old.hidden && node.hidden)
            || (!old.disabled && node.disabled);
        });
      });
    if needs_repair {
      self.context.previous_focus_order = self.context.focus_order();
    } else {
      self.context.previous_focus_order.clear();
    }

    for (identity, mut node) in self.changed.drain() {
      match self.context.nodes.entry(identity) {
        Entry::Occupied(mut entry) => {
          if !self.reordered.contains(&identity) {
            let original = &mut entry.get_mut().children;
            original.append(&mut node.children);
            node.children = mem::take(original);
          }
          entry.insert(node);
        }
        Entry::Vacant(entry) => {
          entry.insert(node);
        }
      }
    }

    for identity in &self.removed {
      self.context.nodes.remove(identity);
      if self.context.root == Some(*identity) {
        self.context.root = None;
      }
    }

    self.provisional.clear();
    for identity in self.layout.drain() {
      self.context.invalidate_branch(identity);
    }
    self.context.arena.release_all(self.removed.drain());
    return Ok(());
  }
}

impl Drop for Batch<'_> {
  /// Rolls back every provisional allocation unless commit took ownership.
  ///
  /// # Panics
  /// Propagates panics from application destructors.
  fn drop(&mut self) {
    self.context.arena.release_all(self.provisional.drain(..));
  }
}

impl UiContext {
  /// Captures eligible identities before any links or flags change.
  ///
  /// # Returns
  /// Parent-first, depth-first order with hidden and disabled branches pruned.
  ///
  /// # Panics
  /// Propagates a panic from a widget's focusability check.
  fn focus_order(&self) -> Vec<WidgetId> {
    let mut order = Vec::new();
    let mut pending = Vec::from_iter(self.root);
    while let Some(identity) = pending.pop() {
      let Some(node) = self.nodes.get(&identity) else {
        continue;
      };
      if node.hidden || node.disabled {
        continue;
      }

      if self.arena.widget(identity).is_some_and(Widget::focusable) {
        order.push(identity);
      }
      pending.extend(node.children.iter().rev());
    }
    return order;
  }

  /// Marks the affected widget and its surviving ancestors for lazy layout.
  ///
  /// # Arguments
  /// - `identity` - Branch whose size or child list changed.
  pub(super) fn invalidate_branch(&mut self, identity: WidgetId) {
    let mut current = Some(identity);
    while let Some(candidate) = current {
      let Some(node) = self.nodes.get(&candidate) else {
        break;
      };
      self.arena.invalidate_layout(candidate);
      current = node.parent;
    }
  }

  /// Applies an immediate edit through the ordered batch validator.
  ///
  /// # Arguments
  /// - `edit` - Single request affecting existing widgets.
  ///
  /// # Returns
  /// Success once the request has been published.
  ///
  /// # Errors
  /// Propagates lookup and structural errors without changing the tree.
  ///
  /// # Panics
  /// Propagates application focusability or destructor panics.
  fn apply(&mut self, edit: Edit) -> Result<(), UiError> {
    let mut batch = Batch::new(self);
    batch.queue.push(edit);
    return batch.commit();
  }

  /// Stages and publishes a new subtree in one immediate batch.
  ///
  /// # Arguments
  /// - `placement` - Sibling anchor or destination parent.
  /// - `widget` - Owned control or nested description.
  ///
  /// # Returns
  /// The new live handle after publication.
  ///
  /// # Errors
  /// Propagates invalid placement, handle and construction failures.
  ///
  /// # Panics
  /// Propagates a destructor panic during cleanup.
  fn insert<T: Widget>(
    &mut self,
    placement: Placement,
    widget: T,
  ) -> Result<WidgetHandle<T>, UiError> {
    let mut batch = Batch::new(self);
    let handle = batch.insert(placement, widget)?;
    batch.commit()?;
    return Ok(handle);
  }

  /// Inserts a widget immediately before an existing sibling.
  ///
  /// # Arguments
  /// - `anchor` - Live non-root widget whose position the new child takes.
  /// - `widget` - Owned control or nested description.
  ///
  /// # Returns
  /// A typed handle to the inserted widget. The anchor keeps its identity.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidTree`] for a root anchor, [`UiError::InvalidHandle`]
  /// for stale or foreign IDs, or a construction error for an invalid subtree.
  ///
  /// # Panics
  /// Propagates a destructor panic during cleanup.
  pub fn insert_before<T: Widget>(
    &mut self,
    anchor: WidgetId,
    widget: T,
  ) -> Result<WidgetHandle<T>, UiError> {
    return self.insert(Placement::Before(anchor), widget);
  }

  /// Appends a new widget after the parent's existing children.
  ///
  /// # Arguments
  /// - `parent` - Live destination in this context.
  /// - `widget` - Owned control or nested description.
  ///
  /// # Returns
  /// A typed handle to the appended widget.
  ///
  /// # Errors
  /// Rejects foreign or expired IDs and malformed subtrees. Use
  /// [`Self::move_child`] to attach an existing widget instead.
  ///
  /// # Panics
  /// Propagates a destructor panic during cleanup.
  pub fn add_child<T: Widget>(
    &mut self,
    parent: WidgetId,
    widget: T,
  ) -> Result<WidgetHandle<T>, UiError> {
    return self.insert(Placement::End(parent), widget);
  }

  /// Moves a subtree within this context, preserving all its handles.
  ///
  /// # Arguments
  /// - `identity` - Live non-root widget to move.
  /// - `parent` - Destination outside the subtree, possibly the same parent.
  /// - `index` - Zero-based destination after detaching the child. The
  ///   remaining child count appends it after the last sibling.
  ///
  /// # Returns
  /// Success once the new parent and sibling order are live.
  ///
  /// # Errors
  /// Rejects foreign or expired IDs with [`UiError::InvalidHandle`]. A root
  /// move, cycle or out-of-range index returns [`UiError::InvalidTree`].
  ///
  /// # Panics
  /// Propagates a panic from a widget's focusability check.
  pub fn move_child(
    &mut self,
    identity: WidgetId,
    parent: WidgetId,
    index: usize,
  ) -> Result<(), UiError> {
    return self.apply(Edit::Move {
      identity,
      parent,
      index,
    });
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
  /// Propagates a focusability panic before publication or a destructor
  /// panic after retiring the subtree.
  pub fn remove(&mut self, identity: WidgetId) -> Result<(), UiError> {
    return self.apply(Edit::Remove(identity));
  }

  /// Shows or hides a branch without changing its descendants' own settings.
  ///
  /// # Arguments
  /// - `identity` - Live root of the branch.
  /// - `visible` - False excludes the branch from layout, drawing and input.
  ///   True allows participation when all ancestors are visible.
  ///
  /// # Returns
  /// Success after recording the local flag and any pending layout work.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] for a foreign or expired identity.
  ///
  /// # Panics
  /// Propagates a panic from a widget's focusability check.
  pub fn set_visible(
    &mut self,
    identity: WidgetId,
    visible: bool,
  ) -> Result<(), UiError> {
    return self.apply(Edit::Visibility { identity, visible });
  }

  /// Enables or disables input for a branch without invalidating its layout.
  ///
  /// # Arguments
  /// - `identity` - Live root of the branch.
  /// - `enabled` - False excludes the branch from input. True allows input
  ///   when the branch is visible and all ancestors are enabled.
  ///
  /// # Returns
  /// Success after recording the flag. Descendants keep their local settings.
  ///
  /// # Errors
  /// Returns [`UiError::InvalidHandle`] for a foreign or expired identity.
  ///
  /// # Panics
  /// Propagates a panic from a widget's focusability check.
  pub fn set_enabled(
    &mut self,
    identity: WidgetId,
    enabled: bool,
  ) -> Result<(), UiError> {
    return self.apply(Edit::Enablement { identity, enabled });
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ui::{
    test_widgets::{
      Heading,
      Slider,
    },
    Column,
    Invalidation,
    Row,
  };

  /// Two columns with one focusable slider each.
  struct Menu {
    /// Owner of all five widgets.
    context: UiContext,
    /// Row containing Audio followed by Devices.
    root: WidgetId,
    /// First column, initially holding Volume.
    audio: WidgetId,
    /// Second column, initially holding Balance.
    devices: WidgetId,
    /// Slider in the branch used for move and removal tests.
    volume: WidgetHandle<Slider>,
    /// Slider that survives changes to the first column.
    balance: WidgetId,
  }

  /// Mounts a clean tree with deterministic sibling and focus order.
  ///
  /// # Returns
  /// Live menu with initial layout requests cleared.
  ///
  /// # Panics
  /// Fails if the fixture cannot mount.
  fn menu() -> Menu {
    let mut context = UiContext::builder().build().unwrap();
    let (root, (audio, devices, volume, balance)) = context
      .mount_with(|builder| {
        let volume = builder.create(Slider::default())?;
        let balance = builder.create(Slider::default())?;
        let audio = builder.create(Column::new().with_child(volume.id()))?;
        let devices = builder.create(Column::new().with_child(balance.id()))?;
        let root = Row::new().with_child(audio.id()).with_child(devices.id());
        return Ok((root, (audio.id(), devices.id(), volume, balance.id())));
      })
      .unwrap();

    for identity in context.nodes.keys() {
      context.arena.take_invalidation(*identity);
    }

    return Menu {
      context,
      root: root.id(),
      audio,
      devices,
      volume,
      balance,
    };
  }

  /// Appends with spare capacity and flag edits reuse the live allocation.
  ///
  /// # Panics
  /// Fails if any edit replaces the sibling buffer or changes its order.
  #[test]
  fn appends_and_flags_reuse_sibling_storage() {
    let Menu {
      mut context, root, ..
    } = menu();
    let children = &mut context.nodes.get_mut(&root).unwrap().children;
    children.reserve(64);
    let storage = children.as_ptr();
    let mut expected = children.clone();

    for _ in 0..64 {
      expected.push(context.add_child(root, Row::new()).unwrap().id());
      assert_eq!(context.nodes[&root].children.as_ptr(), storage);
    }
    for active in [false, true] {
      context.set_visible(root, active).unwrap();
      assert_eq!(context.nodes[&root].children.as_ptr(), storage);
      context.set_enabled(root, active).unwrap();
      assert_eq!(context.nodes[&root].children.as_ptr(), storage);
    }
    assert_eq!(context.nodes[&root].children, expected);
  }

  /// A staged append can become an anchor, then a branch can be retired
  /// with both its original children and further appends.
  ///
  /// # Panics
  /// Fails if an edit sees stale siblings or leaves a detached allocation.
  #[test]
  fn indexed_edits_and_removal_see_staged_appends() {
    let Menu {
      mut context,
      audio,
      devices,
      balance,
      volume,
      ..
    } = menu();
    let mut batch = Batch::new(&mut context);
    let last = batch.insert(Placement::End(devices), Row::new()).unwrap();
    let middle = batch
      .insert(Placement::Before(last.id()), Row::new())
      .unwrap();
    let extra = batch.insert(Placement::End(audio), Row::new()).unwrap();
    batch.queue.push(Edit::Remove(audio));
    batch.commit().unwrap();

    assert_eq!(
      context.nodes[&devices].children,
      [balance, middle.id(), last.id()]
    );
    for retired in [audio, volume.id(), extra.id()] {
      assert!(!context.nodes.contains_key(&retired));
      assert!(context.arena.widget(retired).is_none());
    }
  }

  /// The first move creates the ancestor relationship or sibling count
  /// that makes the second move invalid. Neither edit may become visible.
  ///
  /// # Panics
  /// Fails on a partial commit, surviving provisional ID or failed retry.
  #[test]
  fn later_failure_discards_prior_moves_and_provisional_subtrees() {
    for cycle in [true, false] {
      let Menu {
        mut context,
        audio,
        devices,
        root,
        ..
      } = menu();
      let original = context.nodes.clone();
      let mut batch = Batch::new(&mut context);
      let provisional = batch
        .insert(
          Placement::End(root),
          Column::new().with_child(Slider::default()),
        )
        .unwrap();
      let staged = batch.provisional.clone();
      let movement = Edit::Move {
        identity: audio,
        parent: devices,
        index: 0,
      };
      batch.queue.push(movement);
      batch.queue.push(if cycle {
        Edit::Move {
          identity: devices,
          parent: audio,
          index: 0,
        }
      } else {
        Edit::Move {
          identity: audio,
          parent: devices,
          index: 2,
        }
      });

      let error = batch.commit().unwrap_err();
      assert!(matches!(
        error,
        UiError::InvalidTree {
          operation: "move_child",
          ..
        }
      ));
      assert!(error.to_string().contains(if cycle {
        "descendant"
      } else {
        "index 2"
      }));
      assert_eq!(context.nodes, original);
      assert_eq!(context.arena.live_count(), original.len());
      assert!(context.previous_focus_order.is_empty());

      for identity in staged {
        assert!(context.arena.widget(identity).is_none());
      }
      assert!(context
        .update(provisional, |_| panic!("provisional edit"))
        .is_err());
      for identity in original.keys() {
        assert_eq!(context.arena.take_invalidation(*identity), None);
      }

      context.move_child(audio, devices, 0).unwrap();
      assert_eq!(context.nodes[&audio].parent, Some(devices));
      assert_eq!(context.nodes[&devices].children[0], audio);
    }
  }

  /// Later requests can use provisional handles. A removed slider must
  /// survive only if the prospective tree already moved it elsewhere.
  ///
  /// # Panics
  /// Fails if removal follows the old links or focus order uses new ones.
  #[test]
  fn move_then_remove_uses_prospective_descendants_and_old_focus_order() {
    let Menu {
      mut context,
      root,
      audio,
      devices,
      volume,
      balance,
    } = menu();
    let mut batch = Batch::new(&mut context);
    let selector = batch
      .insert(Placement::Before(volume.id()), Heading::default())
      .unwrap();
    let destination = batch
      .insert(Placement::End(devices), Column::new())
      .unwrap();
    batch.queue.push(Edit::Move {
      identity: volume.id(),
      parent: destination.id(),
      index: 0,
    });
    batch.queue.push(Edit::Remove(audio));
    batch.commit().unwrap();

    assert_eq!(context.nodes[&root].children, [devices]);
    assert_eq!(
      context.nodes[&devices].children,
      [balance, destination.id()]
    );
    assert_eq!(context.nodes[&volume.id()].parent, Some(destination.id()));
    assert_eq!(context.previous_focus_order, [volume.id(), balance]);
    assert_eq!(context.focus_order(), [balance, volume.id()]);
    assert!(context.arena.widget(selector.id()).is_none());

    for identity in [root, devices, destination.id()] {
      assert_eq!(
        context.arena.take_invalidation(identity),
        Some(Invalidation::Layout)
      );
    }
    for identity in [volume.id(), balance] {
      assert_eq!(context.arena.take_invalidation(identity), None);
    }
  }

  /// Reusing all slots of a retired branch must never revive either
  /// identity form, even for a replacement of the same type.
  ///
  /// # Panics
  /// Fails if an old ID or handle can still access a live widget.
  #[test]
  fn removed_branch_expires_every_slot_before_reuse() {
    let Menu {
      mut context,
      root,
      audio,
      volume,
      ..
    } = menu();
    context.remove(audio).unwrap();

    let first = context.add_child(root, Slider::default()).unwrap();
    let second = context.add_child(root, Slider::default()).unwrap();
    let replacements = [first.id(), second.id()];
    for retired in [audio, volume.id()] {
      assert!(replacements
        .iter()
        .any(|new| new.slot == retired.slot
          && new.generation != retired.generation));
      assert!(matches!(
        context.remove(retired),
        Err(UiError::InvalidHandle { .. })
      ));
    }
    assert!(matches!(
      context.update(volume, |_| panic!("expired handle")),
      Err(UiError::InvalidHandle { .. })
    ));
    assert_eq!(context.arena.live_count(), 5);
  }

  /// Sibling indices are interpreted after detachment. Insertion takes
  /// the anchor's old position and dirties only the affected branch.
  ///
  /// # Panics
  /// Fails on incorrect order, eager layout or unrelated invalidation.
  #[test]
  fn selector_and_volume_reorder_without_losing_the_anchor() {
    let Menu {
      mut context,
      root,
      audio,
      devices,
      volume,
      ..
    } = menu();
    let selector = context
      .insert_before(volume.id(), Heading::default())
      .unwrap();
    assert_eq!(context.nodes[&audio].children, [selector.id(), volume.id()]);
    context.move_child(selector.id(), audio, 1).unwrap();
    assert_eq!(context.nodes[&audio].children, [volume.id(), selector.id()]);

    for identity in [audio, root] {
      assert_eq!(
        context.arena.take_invalidation(identity),
        Some(Invalidation::Layout)
      );
    }
    assert_eq!(context.arena.take_invalidation(devices), None);
    context.update(volume, |_| Invalidation::Paint).unwrap();
    assert_eq!(context.arena.take_invalidation(audio), None);
    context.update(volume, |_| Invalidation::Layout).unwrap();
    assert_eq!(
      context.arena.take_invalidation(root),
      Some(Invalidation::Layout)
    );
  }

  /// Ancestor eligibility combines with child flags. Disabling input
  /// leaves layout clean, while hiding changes the branch's space.
  ///
  /// # Panics
  /// Fails if a toggle loses local flags or prunes the wrong branch.
  #[test]
  fn visibility_and_enablement_preserve_local_state() {
    let Menu {
      mut context,
      root,
      audio,
      volume,
      balance,
      ..
    } = menu();
    context.set_enabled(audio, false).unwrap();
    assert_eq!(context.previous_focus_order, [volume.id(), balance]);
    context.set_enabled(audio, false).unwrap();
    assert_eq!(context.focus_order(), [balance]);
    assert_eq!(context.arena.take_invalidation(audio), None);
    assert_eq!(context.arena.take_invalidation(root), None);

    context.set_visible(volume.id(), false).unwrap();
    context.set_enabled(audio, true).unwrap();
    assert_eq!(context.focus_order(), [balance]);
    assert_eq!(
      context.arena.take_invalidation(root),
      Some(Invalidation::Layout)
    );
    context.set_visible(volume.id(), false).unwrap();
    assert_eq!(context.arena.take_invalidation(root), None);

    context.set_visible(root, false).unwrap();
    assert!(context.focus_order().is_empty());
    context.set_visible(root, true).unwrap();
    assert_eq!(context.focus_order(), [balance]);
  }

  /// Container spacing affects dependent measurements even when an
  /// application incorrectly requests a paint-only update.
  ///
  /// # Panics
  /// Fails if a valid spacing change loses the child or leaves layout clean.
  #[test]
  fn spacing_changes_invalidate_the_parent_chain() {
    let mut context = UiContext::builder().build().unwrap();
    let (root, column) = context
      .mount_with(|builder| {
        let column =
          builder.create(Column::new().with_child(Slider::default()))?;
        return Ok((Row::new().with_child(column.id()), column));
      })
      .unwrap();
    context.arena.take_invalidation(root.id());
    context.arena.take_invalidation(column.id());

    context
      .update(column, |container| {
        *container = Column::new().with_spacing(12.0);
        return Invalidation::Paint;
      })
      .unwrap();

    assert_eq!(context.nodes[&column.id()].children.len(), 1);
    for identity in [root.id(), column.id()] {
      assert_eq!(
        context.arena.take_invalidation(identity),
        Some(Invalidation::Layout)
      );
    }
  }

  /// A later flag edit cannot resurrect a removed provisional or live node.
  ///
  /// # Panics
  /// Fails if a removed identity resolves through an earlier private copy.
  #[test]
  fn removed_nodes_cannot_be_edited_again_in_the_same_batch() {
    let Menu {
      mut context,
      audio,
      volume,
      ..
    } = menu();
    let original = context.nodes.clone();
    let mut batch = Batch::new(&mut context);
    batch.queue.push(Edit::Visibility {
      identity: volume.id(),
      visible: false,
    });
    batch.queue.push(Edit::Remove(audio));
    batch.queue.push(Edit::Enablement {
      identity: volume.id(),
      enabled: false,
    });

    assert!(matches!(batch.commit(), Err(UiError::InvalidHandle { .. })));
    assert_eq!(context.nodes, original);
  }
}
