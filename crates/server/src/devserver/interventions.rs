//! Observer interventions and their durable audit records.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use society_sim::{Event, Place};

use super::AppState;

#[derive(Deserialize)]
pub(super) struct InjectRequest {
    /// Observer interventions: whisper, gift, weather, rumor, feast, oath, goal.
    kind: String,
    target: Option<String>,
    to: Option<String>,
    place: Option<String>,
    text: Option<String>,
    amount: Option<u32>,
}

#[allow(
    clippy::too_many_lines,
    reason = "one match over every injectable event kind"
)]
#[allow(
    clippy::significant_drop_tightening,
    reason = "the world lock is held for the whole request on purpose"
)]
pub(super) async fn inject(
    State(s): State<AppState>,
    Json(req): Json<InjectRequest>,
) -> impl IntoResponse {
    let kind = req.kind.clone();
    let mut w = s.world.lock().await;
    let turn = w.turn;
    let summary = crate::diagnostics::inject_summary(
        &req.kind,
        req.target.as_deref().filter(|name| w.agent(name).is_some()),
        req.to.as_deref().filter(|name| w.agent(name).is_some()),
        // Match the case-insensitive lookup the event arms use, so the audit
        // names the place the intervention actually reached.
        req.place.as_deref().and_then(|id| {
            Place::ALL
                .into_iter()
                .find(|p| p.id().eq_ignore_ascii_case(id))
                .map(Place::id)
        }),
    );
    s.audit("inject_attempt", turn, summary.clone());
    let (status, body) = match kind.as_str() {
        "whisper" => {
            let Some(target) = req.target else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"target required"})),
                );
            };
            if w.agent(&target).is_none() {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":"no such agent"})),
                );
            }
            let text = req
                .text
                .unwrap_or_else(|| "a dream you cannot quite recall".into());
            let place = {
                let a = w.agent_mut(&target).expect("checked above");
                a.remember(society_sim::Memory::new(
                    turn,
                    format!("A whisper from the observer: {text}"),
                    0.95,
                    society_sim::MemoryKind::Witnessed,
                ));
                a.place
            };
            w.push_event(Event {
                turn,
                actor: "observer".into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "whisper".into(),
                text: format!("A whisper to {target}: {text}").into(),
                spoken: false,
                social: None,
                intensity: None,
                grounded: None,
                divine: true,
            });
            (StatusCode::OK, json!({"ok": true, "injected": "whisper"}))
        },
        "gift" => {
            let Some(target) = req.target else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"target required"})),
                );
            };
            if w.agent(&target).is_none() {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":"no such agent"})),
                );
            }
            let amount = req.amount.unwrap_or(1).min(5);
            let place = {
                let a = w.agent_mut(&target).expect("checked above");
                a.food += amount;
                a.hunger = 0;
                a.place
            };
            w.push_event(Event {
                turn,
                actor: "observer".into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "gift".into(),
                text: format!("{amount} measures appear beside {target}.").into(),
                spoken: false,
                social: None,
                intensity: None,
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "injected": "gift", "amount": amount}),
            )
        },
        "weather" => {
            #[allow(
                clippy::cast_precision_loss,
                reason = "an injected amount is 0..=5; no precision to lose"
            )]
            let amount = req.amount.unwrap_or(2).min(5) as f32;
            w.set_weather(amount.mul_add(0.35, 0.4));
            let weather = w.weather;
            let weather_text = format!(
                "The weather turns: {} · {} °C · harvest ×{weather:.1}.",
                w.weather_kind.id(),
                w.temperature_c
            );
            w.push_event(Event {
                turn,
                actor: "observer".into(),
                place: Place::Field,
                kind: society_sim::EventKind::Divine,
                action: "weather".into(),
                text: weather_text.into(),
                spoken: false,
                social: None,
                intensity: None,
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "weather": weather, "weather_kind": w.weather_kind.id(), "temperature_c": w.temperature_c}),
            )
        },
        "rumor" => {
            let text = req
                .text
                .unwrap_or_else(|| "someone has been hoarding grain after dark".into());
            let place = req
                .place
                .as_deref()
                .and_then(|id| {
                    w.places
                        .iter()
                        .find(|(p, _)| p.id().eq_ignore_ascii_case(id))
                        .map(|(p, _)| *p)
                })
                .or_else(|| {
                    req.target
                        .as_deref()
                        .and_then(|t| w.agent(t).map(|a| a.place))
                })
                .unwrap_or(Place::Market);
            let hearers: Vec<String> = w
                .living()
                .filter(|a| a.place == place)
                .map(|a| a.name.clone())
                .collect();
            for name in &hearers {
                if let Some(a) = w.agent_mut(name) {
                    a.remember(society_sim::Memory::new(
                        turn,
                        format!("A rumor spreads at {}: {text}", place.id()),
                        0.9,
                        society_sim::MemoryKind::Witnessed,
                    ));
                }
            }
            w.push_event(Event {
                turn,
                actor: "observer".into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "rumor".into(),
                text: format!("Rumor at {}: {text}", place.id()).into(),
                spoken: false,
                social: Some(society_sim::SocialAct::Gossip.id().into()),
                intensity: Some(3.2),
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "injected": "rumor", "place": place.id(), "heard_by": hearers}),
            )
        },
        "feast" => {
            let place = req
                .place
                .as_deref()
                .and_then(|id| {
                    w.places
                        .iter()
                        .find(|(p, _)| p.id().eq_ignore_ascii_case(id))
                        .map(|(p, _)| *p)
                })
                .unwrap_or(Place::Market);
            let amount = req.amount.unwrap_or(4).min(10);
            w.place_state_mut(place).food += amount;
            // A feast writes the bias, not the level (ticket #3): settlement
            // folds it into the hope/stress baseline, so the lift survives
            // the turn and then decays instead of vanishing at once.
            w.morale_bias = (w.morale_bias + 0.15).clamp(-4.0, 4.0);
            w.village_morale = (w.village_morale + 0.15).clamp(0.0, 4.0);
            let attendees: Vec<String> = w
                .living()
                .filter(|a| a.place == place)
                .map(|a| a.name.clone())
                .collect();
            for name in &attendees {
                if let Some(a) = w.agent_mut(name) {
                    a.hunger = 0;
                    for other in &attendees {
                        if other != name {
                            let cur = a.trust_of(other);
                            a.set_trust(other, (cur + 0.25).clamp(0.0, 4.0));
                        }
                    }
                    a.remember(society_sim::Memory::new(
                        turn,
                        format!(
                            "A communal feast warmed {} (+{amount} measures).",
                            place.id()
                        ),
                        0.85,
                        society_sim::MemoryKind::Witnessed,
                    ));
                }
            }
            let village_morale = w.village_morale;
            w.push_event(Event {
                turn,
                actor: "observer".into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "feast".into(),
                text: format!(
                    "A feast is laid at {} (+{amount} food); village morale rises to {:.2}.",
                    place.id(),
                    village_morale
                )
                .into(),
                // Feasts narrate; they speak nothing (ticket #4).
                spoken: false,
                social: None,
                intensity: Some(3.0),
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "injected": "feast", "place": place.id(), "attendees": attendees, "village_morale": w.village_morale}),
            )
        },
        "oath" => {
            let Some(target) = req.target else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"target required"})),
                );
            };
            let Some(to) = req.to else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"`to` villager required"})),
                );
            };
            if w.agent(&target).is_none() || w.agent(&to).is_none() {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":"no such agent"})),
                );
            }
            let text = req.text.unwrap_or_else(|| "share the next harvest".into());
            let place = {
                let a = w.agent_mut(&target).expect("checked above");
                a.promise = Some(society_sim::Promise {
                    to: to.clone(),
                    text: text.clone(),
                    made_turn: turn,
                    kept: None,
                });
                a.remember(society_sim::Memory::new(
                    turn,
                    format!("You swore an oath to {to}: {text}"),
                    0.9,
                    society_sim::MemoryKind::Witnessed,
                ));
                a.place
            };
            if let Some(other) = w.agent_mut(&to) {
                other.remember(society_sim::Memory::new(
                    turn,
                    format!("{target} swore an oath to you: {text}"),
                    0.9,
                    society_sim::MemoryKind::Witnessed,
                ));
            }
            w.push_event(Event {
                turn,
                actor: target.clone().into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "oath".into(),
                text: format!("{target} swore an oath to {to}: {text}").into(),
                spoken: false,
                social: None,
                intensity: Some(3.0),
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "injected": "oath", "from": target, "to": to, "text": text}),
            )
        },
        "goal" => {
            let Some(target) = req.target else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"target required"})),
                );
            };
            let Some(text) = req.text else {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({"error":"text required"})),
                );
            };
            if w.agent(&target).is_none() {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":"no such agent"})),
                );
            }
            let place = {
                let a = w.agent_mut(&target).expect("checked above");
                // The only birth of an explicit goal (ticket #2): the next
                // refresh picks it up unless survival or a promise borrows
                // the turn, and neither clears it.
                a.adopt_explicit_goal(text.clone());
                a.remember(society_sim::Memory::new(
                    turn,
                    format!("A new resolve takes hold: {text}"),
                    0.85,
                    society_sim::MemoryKind::Witnessed,
                ));
                a.place
            };
            w.push_event(Event {
                turn,
                actor: target.clone().into(),
                place,
                kind: society_sim::EventKind::Divine,
                action: "goal".into(),
                text: format!("{target} sets a new goal: {text}").into(),
                spoken: false,
                social: None,
                intensity: None,
                grounded: None,
                divine: true,
            });
            (
                StatusCode::OK,
                json!({"ok": true, "injected": "goal", "target": target, "goal": text}),
            )
        },
        other => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"error": format!("unknown intervention `{other}`")})),
            )
        },
    };
    // A mutating control call is saved immediately, so a restart cannot
    // resurrect a world that already moved on.
    let world_turn = w.turn;
    match s.save_and_track(&w).await {
        Ok(()) => {
            s.audit("inject", world_turn, summary);
            (status, Json(body))
        },
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"ok": false, "save_error": e.to_string()})),
        ),
    }
}
