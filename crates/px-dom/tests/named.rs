#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
//! What is asked for by `id` and `name` is what a walk finds, whatever was done to the tree.

use px_dom::{Arena, By, NodeId, name_of};

fn walk(arena: &Arena, by: &str, name: &str) -> Vec<NodeId> {
    let all = arena.descendants(arena.document());
    all.filter(|n| arena.attribute(*n, by) == Some(name))
        .collect()
}

#[test]
fn what_is_kept_is_what_a_walk_finds() {
    let mut arena = px_dom::parse("<p id=a name=b><i id=c></i><b id=a></b></p>").arena;
    let mut seed = 7u64;
    let mut draw = |of: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        usize::try_from(seed >> 40).unwrap() % of
    };
    let mut nodes: Vec<NodeId> = arena.descendants(arena.document()).collect();
    let names = ["a", "b", "c", "d", ""];
    let id = name_of("", None, "id");
    for step in 0..6000 {
        nodes.retain(|n| arena.get(*n).is_some());
        let node = nodes[draw(nodes.len())];
        let is_element = arena.get(node).unwrap().is_element();
        match draw(9) {
            0 | 1 => {
                if is_element && arena.len() < 300 {
                    let made = arena.clone_subtree(node).unwrap();
                    let _ = arena.append_child(nodes[draw(nodes.len())], made);
                    nodes.push(made);
                }
            }
            2..=4 if is_element => arena.say(node, "id", names[draw(5)]).unwrap(),
            5 if is_element => arena.say(node, "name", names[draw(5)]).unwrap(),
            6 if is_element => {
                arena.remove_attribute(node, &id).unwrap();
            }
            7 if node != arena.document() => arena.detach(node).unwrap(),
            8 if draw(12) == 0 && is_element => {
                arena.remove_subtree(node).unwrap();
            }
            _ => {}
        }
        for (by, of) in [(By::Id, "id"), (By::Name, "name")] {
            let name = names[draw(5)];
            if step % 3 != 0 {
                let found = arena.named(by, name);
                assert_eq!(found, walk(&arena, of, name), "{step} {of} {name}");
            }
        }
    }
}

/// A name that changes for ever does not fill the memory.
#[test]
fn old_names_go() {
    let mut arena = px_dom::parse("<p id=a>").arena;
    let node = arena.named(By::Id, "a")[0];
    for i in 0..100_000 {
        arena.say(node, "id", &format!("n{i}")).unwrap();
    }
    assert!(arena.names_kept() < 2000, "{}", arena.names_kept());
    assert_eq!(arena.named(By::Id, "n99999"), [node]);
    assert_eq!(arena.named(By::Id, "a"), []);
}
