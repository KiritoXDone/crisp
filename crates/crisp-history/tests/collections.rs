#![forbid(unsafe_code)]

mod common;

use crisp_history::*;

#[test]
fn queue_repeats_shelf_deduplicates_and_both_preserve_order() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let a = h.insert(&NewEvent::new(1, Origin::Capture))?;
    let b = h.insert(&NewEvent::new(2, Origin::Pin))?;
    for id in [b, a, b, a] {
        h.enqueue(id)?;
        h.shelf_add(id)?;
    }
    assert!(!h.shelf_add(a)?);
    assert!(h.enqueue(EventId(99)).is_err());
    drop(h);
    let mut h = History::open(dir.path())?;
    assert_eq!(h.peek_all()?, [b, a, b, a]);
    assert!(!h.consume_next(a)?);
    assert!(h.consume_next(b)?);
    assert!(!h.consume_next(b)?);
    assert_eq!(h.peek_all()?, [a, b, a]);
    assert_eq!(h.shelf_list()?, [b, a]);
    assert!(h.shelf_remove(b)?);
    h.shelf_add(b)?;
    assert_eq!(h.shelf_list()?, [a, b]);
    h.delete(a)?;
    assert_eq!(h.peek_all()?, [b]);
    assert_eq!(h.shelf_list()?, [b]);
    h.clear()?;
    assert_eq!(h.pop_next()?, None);
    assert_eq!(h.shelf_list()?, [b]);
    h.shelf_clear()?;
    assert!(h.shelf_list()?.is_empty());
    assert_eq!(h.count()?, 1);
    Ok(())
}

fn pin(event_id: EventId) -> SavedPin {
    SavedPin {
        event_id,
        title: "窗口".into(),
        x: -12,
        y: 23,
        width: 160,
        height: 128,
        zoom: 1.5,
        opacity: 0.8,
        click_through: true,
        text_snippet: Some("snippet 📷".into()),
    }
}

#[test]
fn workspace_restore_is_ordered_atomic_and_obeys_lifetime() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let a = h.insert(&NewEvent::new(1, Origin::Pin))?;
    let b = h.insert(&NewEvent::new(2, Origin::Clipboard))?;
    h.save_workspace("empty", &[])?;
    let layout = vec![pin(b), pin(a), pin(b)];
    h.save_workspace("work", &layout)?;
    let mut invalid = pin(a);
    invalid.zoom = f32::NAN;
    assert!(h.save_workspace("work", &[pin(b), invalid]).is_err());
    assert!(h.save_workspace("work", &[pin(EventId(90))]).is_err());
    drop(h);
    let mut h = History::open(dir.path())?;
    assert_eq!(h.list_workspaces()?, ["empty", "work"]);
    assert_eq!(h.load_workspace("work")?, Some(layout));
    assert_eq!(h.load_workspace("empty")?, Some(vec![]));
    h.delete(b)?;
    assert_eq!(h.load_workspace("work")?, Some(vec![pin(a)]));
    h.save_workspace("work", &[])?;
    assert_eq!(h.load_workspace("work")?, Some(vec![]));
    assert!(h.delete_workspace("work")?);
    assert!(h.load_workspace("work")?.is_none());
    Ok(())
}

#[test]
fn expired_references_are_hidden_before_pruning() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let ids = h.insert_batch(&[NewEvent::new(1, Origin::Pin), NewEvent::new(2, Origin::Pin)])?;
    for &id in &ids {
        h.enqueue(id)?;
        h.shelf_add(id)?;
    }
    h.save_workspace("work", &[pin(ids[0]), pin(ids[1])])?;
    drop(h);
    rusqlite::Connection::open(dir.path().join("history.sqlite3"))?
        .execute("UPDATE events SET expiry_ms=1 WHERE event_id=?", [ids[0].0])?;
    let mut h = History::open(dir.path())?;
    assert!(h.enqueue(ids[0]).is_err());
    assert!(h.shelf_add(ids[0]).is_err());
    assert_eq!(h.peek_all()?, [ids[1]]);
    assert!(!h.consume_next(ids[0])?);
    assert_eq!(h.shelf_list()?, [ids[1]]);
    assert_eq!(h.pop_next()?, Some(ids[1]));
    assert_eq!(h.pop_next()?, None);
    assert_eq!(h.load_workspace("work")?, Some(vec![pin(ids[1])]));
    Ok(())
}

#[test]
fn settings_round_trip_and_sort_by_priority_then_id() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut rule = ActionRule {
        id: "b".into(),
        trigger: "OnCopyText".into(),
        match_pattern: "*".into(),
        action: "AutoTag:工作".into(),
        enabled: true,
        priority: 0,
    };
    h.set_action_rule(&rule)?;
    rule.id = "a".into();
    h.set_action_rule(&rule)?;
    assert_eq!(h.list_action_rules()?[0], rule);
    rule.id = "b".into();
    rule.enabled = false;
    rule.priority = 3;
    h.set_action_rule(&rule)?;
    drop(h);
    let mut h = History::open(dir.path())?;
    assert_eq!(h.list_action_rules()?.len(), 2);
    assert_eq!(h.list_action_rules()?[0], rule);
    assert_eq!(h.get_action_rule("b")?, Some(rule));
    assert!(h.delete_action_rule("b")?);
    assert!(h.get_action_rule("b")?.is_none());
    Ok(())
}
