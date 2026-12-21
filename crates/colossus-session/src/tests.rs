use super::*;
use colossus_contracts::{
    ActorType, ModelContent, ModelContentPart, ModelImageDetail, ModelImageReference, ModelToolCall,
};
use colossus_testkit::{InMemoryEventJournal, assert_session_repository_conformance};

mod lifecycle;

fn actor() -> Actor {
    Actor {
        actor_type: ActorType::User,
        id: "test".into(),
    }
}

#[test]
fn event_sourced_session_repository_passes_shared_conformance() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::rejecting_global_reads());
    assert_session_repository_conformance(|| {
        Box::new(EventSourcedSessionRepository::new(Arc::clone(&journal)))
    });
}

fn message(role: ModelMessageRole, content: &str) -> ModelMessage {
    ModelMessage {
        agent_message_origin: None,
        role,
        content: content.into(),
        tool_call_id: None,
        tool_calls: Vec::new(),
    }
}

#[test]
fn sessions_and_messages_reconstruct_after_repository_restart() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("session-1", Some("Test session"), actor())
        .expect("create");
    repository
        .append_message(
            "session-1",
            "run-1",
            message(ModelMessageRole::User, "hello"),
            actor(),
        )
        .expect("user message");
    repository
        .append_message(
            "session-1",
            "run-1",
            message(ModelMessageRole::Assistant, "hi"),
            actor(),
        )
        .expect("assistant message");

    let reopened = EventSourcedSessionRepository::new(journal);
    let summary = reopened
        .get_session("session-1")
        .expect("summary")
        .expect("session");
    assert_eq!(summary.message_count, 2);
    assert_eq!(summary.last_user_preview.as_deref(), Some("hello"));
    assert_eq!(summary.last_run_id.as_deref(), Some("run-1"));
    let messages = reopened.list_messages("session-1").expect("messages");
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].sequence, 1);
    assert_eq!(messages[1].message.content, "hi");
}

#[test]
fn session_title_changes_are_durable_and_keep_message_history() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("title-session", Some("Opening words"), actor())
        .expect("create");
    repository
        .append_message(
            "title-session",
            "run-one",
            message(ModelMessageRole::User, "Help with releases"),
            actor(),
        )
        .expect("message");
    let updated = repository
        .set_title("title-session", "  Prepare release checklist  ", actor())
        .expect("set title");
    assert_eq!(updated.title.as_deref(), Some("Prepare release checklist"));
    assert_eq!(updated.message_count, 1);
    assert_eq!(updated.last_run_id.as_deref(), Some("run-one"));
    assert_eq!(
        journal
            .read_stream_backwards("session-title:title-session", None, 1)
            .expect("title index")[0]
            .event_type,
        TITLE_INDEX_EVENT
    );

    let reopened = EventSourcedSessionRepository::new(Arc::clone(&journal));
    assert_eq!(
        reopened.list_sessions(10).expect("list")[0]
            .title
            .as_deref(),
        Some("Prepare release checklist")
    );
    assert_eq!(
        reopened
            .list_messages("title-session")
            .expect("history")
            .len(),
        1
    );
    assert!(reopened.set_title("title-session", "\n", actor()).is_err());
    assert!(
        reopened
            .set_title("title-session", "bad\ntitle", actor())
            .is_err()
    );
    assert!(
        reopened
            .set_title("title-session", "bad\u{202e}title", actor())
            .is_err()
    );
    assert!(reopened.set_title("missing", "Valid", actor()).is_err());
}

#[test]
fn multipart_image_messages_reconstruct_with_ordered_metadata_and_text_preview() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("multipart", None, actor())
        .expect("create");
    let image = ModelImageReference {
        artifact_id: format!("artifact-{}", "a".repeat(64)),
        file_name: "screen.png".into(),
        media_type: "image/png".into(),
        size_bytes: 123,
        sha256: "b".repeat(64),
        width_pixels: 800,
        height_pixels: 600,
        detail: ModelImageDetail::Auto,
    };
    let message = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::User,
        content: ModelContent::Parts(vec![
            ModelContentPart::Text {
                text: "inspect this".into(),
            },
            ModelContentPart::Image {
                image: image.clone(),
            },
            ModelContentPart::Text {
                text: "then explain it".into(),
            },
        ]),
        tool_call_id: None,
        tool_calls: Vec::new(),
    };
    repository
        .append_message("multipart", "run-1", message.clone(), actor())
        .expect("multipart message");

    let reopened = EventSourcedSessionRepository::new(journal);
    let recovered = reopened
        .list_messages("multipart")
        .expect("messages")
        .remove(0)
        .message;
    assert_eq!(recovered, message);
    assert_eq!(recovered.content.images().collect::<Vec<_>>(), vec![&image]);
    assert_eq!(
        reopened
            .get_session("multipart")
            .expect("summary")
            .expect("session")
            .last_user_preview
            .as_deref(),
        Some("inspect this\nthen explain it")
    );
}

#[test]
fn message_batches_commit_all_or_none_in_order() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("batched", None, actor())
        .expect("create");
    let assistant = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Assistant,
        content: String::new().into(),
        tool_call_id: None,
        tool_calls: vec![ModelToolCall {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({}),
        }],
    };
    let tool = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Tool,
        content: "done".into(),
        tool_call_id: Some("call-1".into()),
        tool_calls: Vec::new(),
    };
    let appended = repository
        .append_messages(
            "batched",
            "run-1",
            vec![
                SessionMessageAppend {
                    message: assistant,
                    actor: actor(),
                },
                SessionMessageAppend {
                    message: tool,
                    actor: actor(),
                },
            ],
        )
        .expect("atomic batch");
    assert_eq!(
        appended
            .iter()
            .map(|message| message.sequence)
            .collect::<Vec<_>>(),
        [1, 2]
    );

    let invalid = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::User,
        content: "bad".into(),
        tool_call_id: None,
        tool_calls: vec![ModelToolCall {
            call_id: "invalid".into(),
            name: "echo".into(),
            arguments: json!({}),
        }],
    };
    repository
        .append_messages(
            "batched",
            "run-2",
            vec![
                SessionMessageAppend {
                    message: message(ModelMessageRole::User, "would be partial"),
                    actor: actor(),
                },
                SessionMessageAppend {
                    message: invalid,
                    actor: actor(),
                },
            ],
        )
        .expect_err("invalid batch");
    assert_eq!(
        repository.list_messages("batched").expect("messages").len(),
        2,
        "validation must happen before the journal transaction"
    );
}

#[test]
fn pending_tool_turn_blocks_replay_until_messages_settle_atomically() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("guarded", None, actor())
        .expect("create");
    let pending = PendingSessionToolTurn {
        run_id: "run-guarded".into(),
        turn: 1,
        call_ids: vec!["call-guarded".into()],
    };
    repository
        .begin_tool_turn("guarded", pending.clone(), actor())
        .expect("write-ahead marker");

    let reopened = EventSourcedSessionRepository::new(Arc::clone(&journal));
    assert_eq!(
        reopened.pending_tool_turn("guarded").expect("pending"),
        Some(pending.clone())
    );
    reopened
        .append_message(
            "guarded",
            "run-later",
            message(ModelMessageRole::User, "must not replay"),
            actor(),
        )
        .expect_err("ordinary continuation is blocked");

    let assistant = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Assistant,
        content: String::new().into(),
        tool_call_id: None,
        tool_calls: vec![ModelToolCall {
            call_id: "call-guarded".into(),
            name: "echo".into(),
            arguments: json!({}),
        }],
    };
    let tool = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Tool,
        content: "done".into(),
        tool_call_id: Some("call-guarded".into()),
        tool_calls: Vec::new(),
    };
    let appended = reopened
        .complete_tool_turn(
            "guarded",
            &pending,
            vec![
                SessionMessageAppend {
                    message: assistant,
                    actor: actor(),
                },
                SessionMessageAppend {
                    message: tool,
                    actor: actor(),
                },
            ],
            actor(),
        )
        .expect("atomic completion");
    assert_eq!(appended.len(), 2);
    assert_eq!(
        reopened.pending_tool_turn("guarded").expect("settled"),
        None
    );
    assert_eq!(
        reopened.list_messages("guarded").expect("messages").len(),
        2
    );
    for _ in 0..10 {
        reopened
            .append_message(
                "guarded",
                "later",
                message(ModelMessageRole::User, "follow up"),
                actor(),
            )
            .unwrap();
    }
    reopened.set_title("guarded", "Renamed", actor()).unwrap();
    let preflight = reopened.session_preflight("guarded").unwrap().unwrap();
    assert!(!preflight.needs_initial_title);
    assert_eq!(
        preflight.last_assistant_tool_turn,
        Some(colossus_ports::SessionToolTurn {
            run_id: "run-guarded".into(),
            sequence: 1,
        })
    );
    reopened
        .append_message(
            "guarded",
            "later",
            message(ModelMessageRole::Assistant, "done"),
            actor(),
        )
        .unwrap();
    assert_eq!(
        reopened
            .session_preflight("guarded")
            .unwrap()
            .unwrap()
            .last_assistant_tool_turn,
        None
    );
}

#[test]
fn session_preflight_preserves_untitled_drafts_and_explicit_titles() {
    let repository = EventSourcedSessionRepository::new(Arc::new(InMemoryEventJournal::default()));
    assert_eq!(repository.session_preflight("draft").unwrap(), None);
    repository.create_session("draft", None, actor()).unwrap();
    assert!(
        repository
            .session_preflight("draft")
            .unwrap()
            .unwrap()
            .needs_initial_title
    );
    repository
        .set_title("draft", "Existing title", actor())
        .unwrap();
    assert!(
        !repository
            .session_preflight("draft")
            .unwrap()
            .unwrap()
            .needs_initial_title
    );
    repository
        .create_session("preset", Some("Preset"), actor())
        .unwrap();
    assert!(
        !repository
            .session_preflight("preset")
            .unwrap()
            .unwrap()
            .needs_initial_title
    );
}

#[test]
fn settled_prefix_checks_other_writers_and_never_skips_an_unresolved_marker() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let first = EventSourcedSessionRepository::new(journal.clone());
    let second = EventSourcedSessionRepository::new(journal.clone());
    let append = |repo: &EventSourcedSessionRepository| {
        repo.append_message(
            "session",
            "run",
            message(ModelMessageRole::User, "input"),
            actor(),
        )
    };
    first.create_session("session", None, actor()).unwrap();
    assert_eq!(append(&first).unwrap().sequence, 1);
    second.set_title("session", "Title", actor()).unwrap();
    assert_eq!(append(&second).unwrap().sequence, 2);
    assert_eq!(append(&first).unwrap().sequence, 3);
    for expected in 4..=15 {
        assert_eq!(append(&second).unwrap().sequence, expected);
    }
    assert_eq!(append(&first).unwrap().sequence, 16);
    let pending = PendingSessionToolTurn {
        run_id: "tool".into(),
        turn: 1,
        call_ids: vec!["id".into()],
    };
    let guarded = second
        .begin_tool_turn_after(
            "session",
            pending.clone(),
            actor(),
            Default::default(),
            Some(16),
        )
        .unwrap();
    assert_eq!(guarded, None);
    assert!(append(&first).is_err());
    assert!(
        first
            .begin_tool_turn("session", pending.clone(), actor())
            .is_err()
    );
    // Push the pending marker outside a short tail read. A cache miss must
    // validate the entire stream, even when the latest records are titles.
    for i in 0..9 {
        second
            .set_title("session", &format!("Title {i}"), actor())
            .unwrap();
    }
    assert!(append(&first).is_err());
    assert_eq!(first.pending_tool_turn("session").unwrap(), Some(pending));
    assert_eq!(first.list_messages("session").unwrap().len(), 16);
}

#[test]
fn list_is_recent_first_bounded_and_missing_session_rejects_messages() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(journal);
    repository
        .create_session("one", None, actor())
        .expect("one");
    repository
        .create_session("two", None, actor())
        .expect("two");
    assert_eq!(repository.list_sessions(1).expect("list")[0].id, "two");
    let error = repository
        .append_message(
            "missing",
            "run-1",
            message(ModelMessageRole::User, "no"),
            actor(),
        )
        .expect_err("missing session");
    assert!(matches!(error, StoreError::NotFound(_)));
}

#[test]
fn message_pages_are_chronological_bounded_and_cursor_safe() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(journal);
    repository
        .create_session("paged", None, actor())
        .expect("session");
    for index in 1..=7 {
        repository
            .append_message(
                "paged",
                "run-1",
                message(ModelMessageRole::User, &format!("message-{index}")),
                actor(),
            )
            .expect("message");
    }

    let newest = repository
        .list_messages_page("paged", None, 3, 2 * 1024 * 1024)
        .expect("newest page");
    assert_eq!(
        newest
            .messages
            .iter()
            .map(|message| message.sequence)
            .collect::<Vec<_>>(),
        vec![5, 6, 7]
    );
    assert_eq!(newest.before_sequence, Some(5));
    assert!(newest.has_more);

    let older = repository
        .list_messages_page("paged", newest.before_sequence, 3, 2 * 1024 * 1024)
        .expect("older page");
    assert_eq!(
        older
            .messages
            .iter()
            .map(|message| message.sequence)
            .collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    assert_eq!(older.before_sequence, Some(2));
    assert!(older.has_more);

    assert!(matches!(
        repository.list_messages_page("paged", None, 100, 1),
        Err(StoreError::Adapter(message)) if message.contains("bounded page size")
    ));
}

#[test]
fn invalid_message_shapes_fail_before_append() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository = EventSourcedSessionRepository::new(Arc::clone(&journal));
    repository
        .create_session("one", None, actor())
        .expect("create");
    let invalid = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::User,
        content: "bad".into(),
        tool_call_id: None,
        tool_calls: vec![ModelToolCall {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({}),
        }],
    };
    assert!(
        repository
            .append_message("one", "run-1", invalid, actor())
            .is_err()
    );
    assert_eq!(journal.read_stream("session:one").expect("stream").len(), 1);
}
