use super::*;
use crate::users::{Role, UserStore};

async fn stores() -> (TeamStore, UserStore) {
    let dir = tempfile::tempdir().unwrap();
    let pool = spendwall_audit::open_pool(&dir.path().join("t.db")).await.unwrap();
    spendwall_audit::migrations::run_migrations(&pool).await.unwrap();
    std::mem::forget(dir);
    (TeamStore::new(pool.clone()), UserStore::new(pool))
}

#[tokio::test]
async fn create_list_and_duplicate_name() {
    let (teams, _users) = stores().await;
    let a = teams.create_team("research").await.unwrap();
    let b = teams.create_team("ops").await.unwrap();
    assert_ne!(a.id, b.id);
    let all = teams.list_teams().await.unwrap();
    assert_eq!(all.len(), 2);
    // Case-insensitive duplicate is a typed client error, not an infra error.
    assert!(matches!(teams.create_team("RESEARCH").await, Err(TeamCreateError::DuplicateName)));
}

#[tokio::test]
async fn membership_add_remove_and_team_ids_for() {
    let (teams, users) = stores().await;
    let u = users.create("alice", "passwordpassword", Role::Member).await.unwrap();
    let t1 = teams.create_team("t1").await.unwrap();
    let t2 = teams.create_team("t2").await.unwrap();

    assert!(teams.team_ids_for(u.id).await.unwrap().is_empty());
    teams.add_member(t1.id, u.id).await.unwrap();
    teams.add_member(t2.id, u.id).await.unwrap();
    // Idempotent re-add.
    teams.add_member(t1.id, u.id).await.unwrap();
    assert_eq!(teams.team_ids_for(u.id).await.unwrap(), vec![t1.id, t2.id]);
    assert_eq!(teams.members_of(t1.id).await.unwrap(), vec![u.id]);

    assert!(teams.remove_member(t1.id, u.id).await.unwrap());
    assert!(!teams.remove_member(t1.id, u.id).await.unwrap()); // already gone
    assert_eq!(teams.team_ids_for(u.id).await.unwrap(), vec![t2.id]);
}

#[tokio::test]
async fn set_memberships_replaces_atomically_and_skips_unknown_team() {
    let (teams, users) = stores().await;
    let u = users.create("bob", "passwordpassword", Role::Member).await.unwrap();
    let t1 = teams.create_team("t1").await.unwrap();
    let t2 = teams.create_team("t2").await.unwrap();
    let t3 = teams.create_team("t3").await.unwrap();

    teams.set_memberships(u.id, &[t1.id, t2.id]).await.unwrap();
    assert_eq!(teams.team_ids_for(u.id).await.unwrap(), vec![t1.id, t2.id]);

    // Replace (not merge): t1 drops, t3 added; an unknown id 9999 is skipped.
    teams.set_memberships(u.id, &[t2.id, t3.id, 9999]).await.unwrap();
    assert_eq!(teams.team_ids_for(u.id).await.unwrap(), vec![t2.id, t3.id]);

    // Empty set clears all memberships.
    teams.set_memberships(u.id, &[]).await.unwrap();
    assert!(teams.team_ids_for(u.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn deleting_user_cascades_membership() {
    let (teams, users) = stores().await;
    let u = users.create("carol", "passwordpassword", Role::Member).await.unwrap();
    let t1 = teams.create_team("t1").await.unwrap();
    teams.add_member(t1.id, u.id).await.unwrap();
    assert!(users.delete("carol").await.unwrap());
    // FK cascade removed the membership row.
    assert!(teams.members_of(t1.id).await.unwrap().is_empty());
}

#[tokio::test]
async fn deleting_team_cascades_membership_and_assignments() {
    let (teams, users) = stores().await;
    let u = users.create("dave", "passwordpassword", Role::Member).await.unwrap();
    let t1 = teams.create_team("t1").await.unwrap();
    teams.add_member(t1.id, u.id).await.unwrap();
    teams.assign_agent("agent-x", t1.id).await.unwrap();

    assert!(teams.delete_team(t1.id).await.unwrap());
    assert!(teams.team_ids_for(u.id).await.unwrap().is_empty());
    assert!(teams.agent_assignments().await.unwrap().is_empty());
}

#[tokio::test]
async fn agent_assignment_upsert_and_unassign() {
    let (teams, _users) = stores().await;
    let t1 = teams.create_team("t1").await.unwrap();
    let t2 = teams.create_team("t2").await.unwrap();

    teams.assign_agent("agent-1", t1.id).await.unwrap();
    assert_eq!(teams.agent_assignments().await.unwrap().get("agent-1"), Some(&t1.id));
    // Re-assign overwrites.
    teams.assign_agent("agent-1", t2.id).await.unwrap();
    assert_eq!(teams.agent_assignments().await.unwrap().get("agent-1"), Some(&t2.id));

    assert!(teams.unassign_agent("agent-1").await.unwrap());
    assert!(!teams.unassign_agent("agent-1").await.unwrap());
    assert!(teams.agent_assignments().await.unwrap().is_empty());
}

#[tokio::test]
async fn team_exists() {
    let (teams, _users) = stores().await;
    let t = teams.create_team("t1").await.unwrap();
    assert!(teams.team_exists(t.id).await.unwrap());
    assert!(!teams.team_exists(9999).await.unwrap());
}
