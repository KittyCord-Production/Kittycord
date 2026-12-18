use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use crate::plugin_api::surface_classes::{self, ElementId, PointerTarget};

struct Node {
    target: Arc<PointerTarget>,
    focus_keys: Vec<[u32; 2]>,
}

struct Hit {
    target: PointerTarget,
    focus_keys: Vec<[u32; 2]>,
}

pub(super) struct CachedHit {
    pub target: PointerTarget,
    pub focus_keys: Vec<[u32; 2]>,
}

#[derive(Default)]
pub(super) struct Frame {
    pub native_window: usize,
    nodes: Vec<Node>,
    hits: HashMap<usize, Hit>,
    siblings: HashMap<u64, u32>,
}

impl Frame {
    pub(super) fn enter(
        &mut self,
        window: usize,
        native_id: &str,
        key: Option<u64>,
        bounds: [f32; 4],
        mount: Option<(u64, &'static str)>,
        hover_actor: bool,
    ) -> bool {
        if (self.native_window != 0 && self.native_window != window)
            || !bounds.iter().all(|coordinate| coordinate.is_finite())
        {
            return false;
        }
        let (id, surface) = if let Some((id, surface)) = mount {
            (ElementId::Surface(id), surface)
        } else if let Some((branch, id, surface)) = self.next_descendant(native_id, key) {
            let ordinal = self.siblings.entry(branch).or_default();
            *ordinal = ordinal.saturating_add(1);
            (id, surface)
        } else {
            return false;
        };
        self.native_window = window;
        let parent = self.nodes.last().map(|node| Arc::clone(&node.target));
        self.nodes.push(Node {
            target: Arc::new(PointerTarget {
                suppresses_hitbox: false,
                hover_actor,
                id,
                surface,
                native_id: native_id.into(),
                bounds,
                parent,
            }),
            focus_keys: Vec::new(),
        });
        true
    }

    fn next_descendant(&self, native_id: &str, key: Option<u64>) -> Option<(u64, ElementId, &'static str)> {
        let parent = self.nodes.last()?.target.as_ref();
        let mut hash = DefaultHasher::new();
        (parent.id, native_id, key).hash(&mut hash);
        let branch = hash.finish();
        self.siblings.get(&branch).copied().unwrap_or_default().hash(&mut hash);
        Some((branch, ElementId::Descendant(hash.finish()), parent.surface))
    }

    // Prepaint can predict the same identity before the next native hitbox
    // exists. Sibling counters advance only when GPUI actually enters it.
    pub(super) fn next_descendant_id(&self, native_id: &str, key: Option<u64>) -> Option<ElementId> {
        self.next_descendant(native_id, key).map(|(_, id, _)| id)
    }

    pub(super) fn hit_contains(&self, ids: impl Iterator<Item = usize>, element: ElementId) -> bool {
        ids.filter_map(|id| self.hits.get(&id))
            .any(|hit| hit.target.id == element || hit.target.ancestors().any(|ancestor| ancestor.id == element))
    }

    pub(super) fn hovered_actors(&self, ids: impl Iterator<Item = usize>) -> HashSet<ElementId> {
        ids.filter_map(|id| self.hits.get(&id))
            .flat_map(|hit| std::iter::once(&hit.target).chain(hit.target.ancestors()))
            .filter(|target| target.hover_actor)
            .map(|target| target.id)
            .collect()
    }

    pub(super) fn leave(&mut self, hitbox: Option<usize>) {
        let node = self.nodes.pop();
        if let (Some(node), Some(hitbox)) = (node, hitbox) {
            self.hits.insert(
                hitbox,
                Hit {
                    target: Arc::unwrap_or_clone(node.target),
                    focus_keys: node.focus_keys,
                },
            );
        }
    }

    pub(super) fn register_focus(&mut self, key: [u32; 2]) -> Option<PointerTarget> {
        let node = self.nodes.last_mut()?;
        if !node.focus_keys.contains(&key) {
            node.focus_keys.push(key);
        }
        Some(node.target.as_ref().clone())
    }

    pub(super) fn has_target(&self) -> bool {
        !self.nodes.is_empty()
    }

    pub(super) fn suppress_hitbox(&mut self, id: ElementId) {
        if let Some(node) = self.nodes.last_mut().filter(|node| node.target.id == id) {
            Arc::make_mut(&mut node.target).suppresses_hitbox = true;
        }
    }

    pub(super) fn suppressed_capture_mask(&self) -> u8 {
        self.nodes
            .iter()
            .filter(|node| matches!(node.target.id, ElementId::Surface(_)) && node.target.suppresses_hitbox)
            .fold(0, |mask, node| mask | surface_classes::event_mask(node.target.surface))
    }

    pub(super) fn current_id(&self) -> Option<ElementId> {
        self.nodes.last().map(|node| node.target.id)
    }

    pub(super) fn ancestor_ids(&self) -> impl Iterator<Item = ElementId> + '_ {
        self.nodes.iter().map(|node| node.target.id)
    }

    pub(super) fn keep_cached_hits(
        &mut self,
        previous: &mut Self,
        live: impl Iterator<Item = (usize, Option<[f32; 4]>)>,
    ) -> Vec<CachedHit> {
        if self.native_window != previous.native_window {
            return Vec::new();
        }
        let mut cached = Vec::new();
        let mut suppressed = Vec::new();
        let mut remembered = HashSet::new();
        for (id, bounds) in live {
            if let std::collections::hash_map::Entry::Vacant(entry) = self.hits.entry(id)
                && let Some(mut hit) = previous.hits.remove(&id)
            {
                if let Some(bounds) = bounds.filter(|bounds| bounds.iter().all(|value| value.is_finite())) {
                    hit.target.bounds = bounds;
                }
                if matches!(hit.target.id, ElementId::Surface(_)) || !hit.focus_keys.is_empty() {
                    cached.push(CachedHit {
                        target: hit.target.clone(),
                        focus_keys: hit.focus_keys.clone(),
                    });
                }
                for ancestor in hit
                    .target
                    .ancestors()
                    .filter(|ancestor| matches!(ancestor.id, ElementId::Surface(_)) && ancestor.suppresses_hitbox)
                {
                    if remembered.insert(ancestor.id) {
                        suppressed.push(CachedHit {
                            target: ancestor.clone(),
                            focus_keys: Vec::new(),
                        });
                    }
                }
                entry.insert(hit);
            }
        }
        cached.extend(suppressed);
        cached
    }

    pub(super) fn first_hit(&self, ids: impl Iterator<Item = usize>) -> Option<&PointerTarget> {
        ids.filter_map(|id| self.hits.get(&id)).next().map(|hit| &hit.target)
    }

    pub(super) fn choose(&self, ids: impl Iterator<Item = usize>, root: u64) -> (Option<PointerTarget>, bool) {
        if let Some(first) = self.first_hit(ids) {
            let root = ElementId::Surface(root);
            let within = first.id == root || first.ancestors().any(|ancestor| ancestor.id == root);
            return (Some(first.clone()), within);
        }
        (None, true)
    }
}

#[test]
fn surface_targets_follow_native_hit_order_and_keep_identity_across_redraws() {
    fn render(first_hit: usize) -> Frame {
        let mut frame = Frame::default();
        assert!(frame.enter(1, "root", None, [0.0, 0.0, 99.0, 99.0], Some((20, "guildBar")), true));
        assert!(frame.enter(1, "child", Some(1), [4.0, 1.0, 12.0, 24.0], None, false));
        frame.leave(Some(first_hit));
        assert!(frame.enter(1, "child", Some(2), [8.0, 2.0, 30.0, 12.0], None, false));
        frame.leave(Some(first_hit + 1));
        frame.leave(Some(first_hit + 2));
        frame
    }
    let first = render(30);
    let second = render(60);
    let (target, within) = first.choose([31, 30, 32].into_iter(), 20);
    let target = target.unwrap();
    assert!(within);
    assert_eq!(target.bounds[2], 30.0);
    assert_eq!(second.choose([61, 62].into_iter(), 20).0.unwrap().id, target.id);
    assert_ne!(second.choose([60, 62].into_iter(), 20).0.unwrap().id, target.id);
    assert!(!second.choose([61].into_iter(), 30).1);
    let root = ElementId::Surface(20);
    assert!(second.hit_contains([999, 61].into_iter(), root));
    assert!(second.hit_contains([61].into_iter(), target.id));
    assert!(!second.hit_contains([60].into_iter(), target.id));
    assert_eq!(second.hovered_actors([60, 62].into_iter()), HashSet::from([root]));
    assert_eq!(second.hovered_actors([61].into_iter()), HashSet::from([root]));
    assert!(second.hovered_actors([999].into_iter()).is_empty());
}

#[test]
fn surface_targets_keep_reused_hitboxes_until_gpui_removes_them() {
    let mut previous = Frame::default();
    assert!(previous.enter(1, "root", None, [0.0, 0.0, 99.0, 99.0], Some((20, "guildBar")), true));
    assert!(previous.enter(1, "child", None, [4.0, 1.0, 12.0, 24.0], None, false));
    previous.leave(Some(30));
    assert!(previous.enter(1, "button", None, [6.0, 1.0, 12.0, 24.0], None, false));
    let focus = [2, 4];
    let focused = previous.register_focus(focus).unwrap();
    previous.leave(Some(31));
    previous.leave(Some(32));

    let bounds = [12.0, 1.0, 12.0, 24.0];
    let root = [0.0, 0.0, 99.0, 99.0];
    let mut frame = Frame {
        native_window: 1,
        ..Frame::default()
    };
    let cached = frame.keep_cached_hits(&mut previous, [(31, Some(bounds)), (32, None)].into_iter());
    assert_eq!(cached.len(), 2);
    assert_eq!(cached[1].target.id, ElementId::Surface(20));
    assert_eq!(cached[1].target.bounds, root);
    assert_eq!(cached[0].focus_keys, [focus]);
    assert_eq!(cached[0].target.id, focused.id);
    assert!(frame.choose([30].into_iter(), 20).0.is_none());
    let (target, within) = frame.choose([31].into_iter(), 20);
    assert!(within);
    let target = target.unwrap();
    assert_eq!(target.id, focused.id);
    assert_eq!(target.bounds, bounds);
}

#[test]
fn surface_targets_keep_a_suppressed_mount_for_cached_child_hitboxes() {
    let mut previous = Frame::default();
    let bounds = [0.0, 0.0, 10.0, 10.0];
    assert!(previous.enter(1, "sidebar-nav", None, bounds, Some((20, "sidebar")), false));
    previous.suppress_hitbox(ElementId::Surface(20));
    assert!(previous.enter(1, "control", None, bounds, None, false));
    previous.leave(Some(34));
    previous.leave(None);

    let mut next = Frame {
        native_window: 1,
        ..Default::default()
    };
    let remembered = next.keep_cached_hits(&mut previous, [(34, Some(bounds))].into_iter());
    assert_eq!(remembered.len(), 1);
    assert_eq!(remembered[0].target.id, ElementId::Surface(20));
    assert!(remembered[0].target.suppresses_hitbox);
    let target = next.first_hit([34].into_iter()).unwrap();
    assert!(target.ancestors().any(|ancestor| ancestor.suppresses_hitbox));
}
