//! Unified anomaly sampling, rendering, and navigation regressions.

use super::*;
use velt_core::{ProcessKey, RuleAction, WatchdogRule};
use velt_state::{AnomalyDetector, AnomalyKind, AnomalyPhase, AnomalyTransition};

const MB: u64 = 1024 * 1024;

fn memory_rule() -> WatchdogRule {
    WatchdogRule {
        id: 77,
        process_pattern: "SAMPLE.EXE".into(),
        action: RuleAction::MemoryAlertMb(80),
        enabled: true,
    }
}

#[test]
fn anomaly_sampling_and_transitions_reuse_all_storage() {
    let mut detector = AnomalyDetector::new();
    let mut p = watch_process();
    p.cpu_percent = 90.0;
    p.is_hung = true;
    detector.set_rules(&[memory_rule()]);
    detector.update(std::slice::from_ref(&p), 0);
    COUNT.with(|c| c.set(Some(0)));
    for t in 1..=240 {
        p.commit_bytes = (100 + t * 5) * MB;
        p.handles = 1000 + t as u32 * 40;
        detector.update(std::slice::from_ref(&p), t * 1000);
    }
    let count = COUNT.with(|c| c.replace(None)).unwrap_or(0);
    assert_eq!(count, 0);
    assert_eq!(detector.alerts().len(), 5);
    assert_eq!(detector.active_process_count(), 1);
}

#[test]
fn rule_evaluator_rearming_has_no_warmed_allocations() {
    let mut evaluator = velt_core::RuleEvaluator::new();
    let mut events = Vec::with_capacity(8);
    let rules = [memory_rule()];
    let mut p = watch_process();
    evaluator.evaluate_into(&rules, std::slice::from_ref(&p), &mut events);
    COUNT.with(|c| c.set(Some(0)));
    for t in 0..100 {
        p.commit_bytes = if t % 2 == 0 { 60 * MB } else { 100 * MB };
        evaluator.evaluate_into(&rules, std::slice::from_ref(&p), &mut events);
    }
    let count = COUNT.with(|c| c.replace(None)).unwrap_or(0);
    assert_eq!(count, 0);
    assert_eq!(events.len(), 1);
}

fn anomalous_state() -> AppState {
    let mut state = AppState::new();
    let mut p = watch_process();
    p.cpu_percent = 90.0;
    p.is_hung = true;
    state.leak_detector.set_rules(&[memory_rule()]);
    for t in 0..=90 {
        p.commit_bytes = (100 + t * 5) * MB;
        p.handles = 1000 + t as u32 * 40;
        let mut healthy = p.clone();
        healthy.pid += 1;
        healthy.cpu_percent = 0.0;
        healthy.is_hung = false;
        healthy.commit_bytes = MB;
        healthy.handles = 10;
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: t * 1000,
            summary: Default::default(),
            processes: vec![p.clone(), healthy],
            ports: vec![],
        }));
    }
    state
}

#[test]
fn anomaly_badges_drawer_filter_and_narrow_menu_render_without_allocations()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        let mut state = anomalous_state();
        let rows = state.visible_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(state.anomaly_count_for_row(&rows[0], true), 1);
        state.toggle_group_expanded("sample.exe");
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let items = state.visible_process_items();
        let healthy = items
            .iter()
            .find(|i| i.is_group_child && i.row.pid == 2001)
            .unwrap();
        let affected = items
            .iter()
            .find(|i| i.is_group_child && i.row.pid == 2000)
            .unwrap();
        assert_eq!(state.anomaly_count_for_row(&healthy.row, false), 0);
        assert_eq!(state.anomaly_count_for_row(&affected.row, false), 1);
        state.select_process(2000);
        ui.drawer_open = true;
        ui.drawer_progress = 1.0;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::MuteAnomaly(_)))
        );
        state.leak_filter_only = true;
        state.leak_detector.set_enabled(false);
        state.view_rev += 1;
        ui.drawer_progress = 0.0;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(state.leak_filter_only);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| h.action == UiAction::ToggleLeakFilter)
        );
        ui.resize(640, 600, 96);
        ui.col_menu_open = true;
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| h.action == UiAction::ToggleLeakFilter)
        );
        Ok(())
    })
}

#[test]
fn each_diagnosis_offers_only_appropriate_actions() {
    let state = anomalous_state();
    let p = &state.latest.as_ref().unwrap().processes[0];
    let row = velt_state::ProcessRow::from(p);
    for alert in state.leak_alerts() {
        let (_, action) = crate::tabs::processes::anomaly_suggestion(alert, &row);
        assert_eq!(
            matches!(action, UiAction::EmptyWorkingSetPid(..)),
            alert.kind.is_memory()
        );
        if alert.kind == AnomalyKind::Hung {
            assert_eq!(action, UiAction::AnalyzeWaitChain(ProcessKey::from(p)));
        }
    }
    assert_eq!(row.status_label(), Some("无响应"));
}

#[test]
fn anomaly_toasts_preserve_instance_targets_across_ordinary_messages() -> windows_core::Result<()> {
    let mut ui = VeltUi::new(96)?;
    let mut state = anomalous_state();
    let event = std::iter::from_fn(|| state.leak_detector.pop_event())
        .find(|e| e.transition == AnomalyTransition::Activated)
        .unwrap();
    ui.queue_anomaly_alert(event);
    assert_eq!(
        ui.toast_target,
        Some((event.anomaly.key, event.anomaly.kind))
    );
    ui.show_toast("已保存");
    assert_eq!(ui.toast_target, None);
    ui.toast_hold_ticks = 0;
    ui.toast_alpha = 0.0;
    ui.tick_animations(&state);
    assert_eq!(
        ui.toast_target,
        Some((event.anomaly.key, event.anomaly.kind))
    );
    ui.dismiss_anomaly_notifications(event.anomaly.key);
    assert!(ui.status_toast.is_none());
    assert!(ui.pending_alerts.is_empty());
    assert_eq!(event.anomaly.phase, AnomalyPhase::Active);
    ui.queue_anomaly_alert(event);
    let mut recovered = state.latest.as_ref().unwrap().processes[0].clone();
    recovered.commit_bytes = MB;
    recovered.handles = 10;
    recovered.is_hung = false;
    for t in 91..=107 {
        state
            .leak_detector
            .update(std::slice::from_ref(&recovered), t * 1000);
    }
    assert_eq!(state.leak_alerts().len(), 1);
    assert_eq!(state.leak_alerts()[0].kind, AnomalyKind::Cpu);
    ui.sync_anomaly_notifications(&state.leak_detector);
    assert!(ui.toast_target.is_none());
    Ok(())
}

#[test]
fn toast_hit_target_and_frozen_filter_follow_live_anomalies()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(1240, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(1240, 780, 96);
        let mut state = anomalous_state();
        state.leak_filter_only = true;
        state.paused = true;
        let event = std::iter::from_fn(|| state.leak_detector.pop_event())
            .find(|e| e.transition == AnomalyTransition::Activated)
            .unwrap();
        ui.queue_anomaly_alert(event);
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        let rect = ui
            .hit_regions
            .iter()
            .find(|h| h.action == UiAction::RevealAnomaly(event.anomaly.key))
            .unwrap()
            .rect;
        assert_eq!(
            ui.hit_test(rect.x + 4.0, rect.y + 4.0),
            UiAction::RevealAnomaly(event.anomaly.key)
        );
        assert!(
            ui.cached_proc_items
                .iter()
                .any(|i| i.category_header.is_none())
        );
        let displayed = state.latest.as_ref().unwrap().clone();
        state.apply_snapshot(Arc::new(velt_core::SystemSnapshot {
            timestamp_ms: 91_000,
            summary: Default::default(),
            processes: vec![],
            ports: vec![],
        }));
        assert!(Arc::ptr_eq(state.latest.as_ref().unwrap(), &displayed));
        ui.sync_anomaly_notifications(&state.leak_detector);
        assert!(ui.status_toast.is_none());
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(ui.cached_proc_items.is_empty());
        assert!(state.paused && state.leak_filter_only);
        Ok(())
    })
}

#[test]
fn partial_wait_chain_report_renders_coverage_without_allocations()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(900, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(900, 780, 96);
        ui.wait_chain_modal = Some(velt_core::WaitChainReport {
            key: ProcessKey::new(2000, 100),
            queried_threads: 0,
            failed_threads: 2,
            skipped_threads: 10,
            is_deadlock: false,
            nodes: vec![],
            summary: "无法判断是否存在死锁".into(),
        });
        let state = AppState::new();
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| h.action == UiAction::CloseWaitChainModal)
        );
        Ok(())
    })
}

#[test]
fn custom_rule_threshold_edits_validates_and_renders_without_allocations()
-> Result<(), Box<dyn std::error::Error>> {
    with_render_window(900, 780, |hwnd| {
        let mut ui = VeltUi::new(96)?;
        ui.set_render_preference(RenderPreference::Software);
        ui.resize(900, 780, 96);
        ui.set_active_tab(ActiveTab::Settings);
        ui.set_settings_category(3);
        ui.rule_action_idx = 2;
        ui.set_focused_input(FocusedInput::RuleMemory);
        ui.text_selected_all = true;
        ui.insert_str_focused_text(&mut String::new(), "2048");
        assert_eq!(ui.current_rule_action(), RuleAction::MemoryAlertMb(2048));
        for invalid in ["0", "-1", "abc", "18446744073709551615"] {
            ui.rule_memory_input = invalid.into();
            assert!(ui.rule_memory_threshold().is_none());
        }
        ui.rule_memory_input = "4096".into();
        let state = AppState::new();
        assert_warmed_no_alloc(|| ui.paint(hwnd, &state));
        Ok(())
    })
}
