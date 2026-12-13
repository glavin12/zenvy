use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use crate::{
    error::Result,
    profile::{Preference, PreferenceValue},
};

#[derive(FromRow)]
struct Role {
    id: Uuid,
    company_id: Uuid,
    evidence_id: Uuid,
    work_evidence_id: Uuid,
    title: String,
    target_function: Option<String>,
    level: Option<String>,
    employment_type: Option<String>,
    work_mode: Option<String>,
    location: Option<String>,
    countries: Option<Vec<String>>,
    work_authorizations: Option<Vec<String>>,
    timezones: Option<Vec<String>>,
    relocation_required: Option<bool>,
    apply_url: String,
    tags: Vec<String>,
    work_tags: Vec<String>,
    last_seen_at: DateTime<Utc>,
}

struct Eligibility {
    unresolved: BTreeSet<&'static str>,
    conflict: bool,
}

impl Eligibility {
    fn verify(
        &mut self,
        field: &'static str,
        candidate: &[String],
        available: Option<&[String]>,
        required: bool,
    ) {
        let Some(proof) = available.filter(|proof| !proof.is_empty()) else {
            if required {
                self.unresolved.insert(field);
            }
            return;
        };
        if candidate.is_empty() {
            if required {
                self.unresolved.insert(field);
            }
        } else if required && !proof.iter().any(|value| candidate.contains(value)) {
            self.conflict = true;
        }
    }
}
fn preference<'a>(
    preferences: &'a BTreeMap<String, Preference>,
    key: &str,
) -> (&'a [String], bool) {
    match preferences.get(key) {
        Some(Preference {
            value: PreferenceValue::Tags(values),
            required,
        }) => (values, *required),
        _ => (&[], false),
    }
}
fn singular(role_value: &Option<String>) -> Option<&[String]> {
    role_value.as_ref().map(std::slice::from_ref)
}
fn evaluate(role: &Role, preferences: &BTreeMap<String, Preference>) -> Option<Eligibility> {
    let mut eligibility = Eligibility {
        unresolved: BTreeSet::new(),
        conflict: false,
    };
    for (key, proof) in [
        ("levels", singular(&role.level)),
        ("employment_types", singular(&role.employment_type)),
        ("work_modes", singular(&role.work_mode)),
        ("target_functions", singular(&role.target_function)),
    ] {
        let (candidate, required) = preference(preferences, key);
        eligibility.verify(key, candidate, proof, required);
    }
    let (countries, required) = preference(preferences, "work_countries");
    eligibility.verify(
        "work_countries",
        countries,
        role.countries.as_deref(),
        required || role.countries.is_some(),
    );
    if role.countries.as_ref().is_none_or(Vec::is_empty) {
        eligibility.unresolved.insert("work_countries");
    }
    for (key, proof) in [
        ("work_authorizations", role.work_authorizations.as_deref()),
        ("timezones", role.timezones.as_deref()),
    ] {
        let (values, required) = preference(preferences, key);
        eligibility.verify(key, values, proof, required || proof.is_some());
    }
    if role.relocation_required == Some(true) {
        match preferences
            .get("willing_to_relocate")
            .map(|preference| &preference.value)
        {
            Some(PreferenceValue::Flag(false)) => eligibility.conflict = true,
            Some(PreferenceValue::Flag(true)) => {}
            _ => {
                eligibility.unresolved.insert("relocation");
            }
        }
    }
    (!eligibility.conflict).then_some(eligibility)
}

pub(crate) struct RoleMatch {
    pub company: Uuid,
    pub role_id: Uuid,
    pub role_evidence_id: Uuid,
    pub work_evidence_id: Uuid,
    pub score: i32,
    pub eligibility: &'static str,
    pub checked: DateTime<Utc>,
    pub reason: String,
    pub features: Value,
    pub cards: Vec<Value>,
}

pub(crate) async fn shortlist(
    db: &mut PgConnection,
    owner: Uuid,
    profile: Uuid,
    preferences: &BTreeMap<String, Preference>,
) -> Result<Vec<RoleMatch>> {
    let (target, _) = preference(preferences, "target_functions");
    let rows: Vec<Role> = sqlx::query_as(
        "WITH work AS (SELECT evidence_id,tags FROM zenv.profile_claims p JOIN zenv.evidence e ON e.id = p.evidence_id
            WHERE p.candidate_id=$1 AND p.profile_id=$2 AND p.state IN ('accepted','edited') AND e.verification_state='verified'),
         relevant AS (SELECT r.* FROM zenv.roles r JOIN zenv.companies c ON c.id=r.company_id JOIN zenv.evidence e ON e.id=r.evidence_id
           WHERE r.state='open' AND c.status='active' AND e.scope='public' AND e.verification_state='verified' AND e.permission_scope='catalog'
           AND NOT EXISTS (SELECT FROM zenv.evidence newer WHERE newer.supersedes_id=e.id)
           AND (r.tags && ARRAY(SELECT DISTINCT unnest(tags) FROM work)
                OR to_tsvector('simple',r.title || ' ' || coalesce(r.target_function,'')) @@ websearch_to_tsquery('simple', $4)
                OR r.target_function=ANY($3))
           ORDER BY r.last_seen_at DESC,r.id LIMIT 30)
         SELECT r.id,r.company_id,r.evidence_id,w.evidence_id AS work_evidence_id,r.title,r.target_function,r.level,r.employment_type,r.work_mode,
            r.location,r.countries,r.work_authorizations,r.timezones,r.relocation_required,r.apply_url,r.tags,w.tags AS work_tags,r.last_seen_at
         FROM relevant r JOIN work w ON r.tags && w.tags"
    ).bind(owner).bind(profile).bind(target).bind(target.join(" OR ")).fetch_all(db).await?;
    let mut ranked = Vec::new();
    for role in rows {
        let Some(evaluation) = evaluate(&role, preferences) else {
            continue;
        };
        let tags: Vec<_> = role
            .work_tags
            .iter()
            .filter(|tag| role.tags.contains(tag))
            .collect();
        let exact_function = role
            .target_function
            .as_ref()
            .is_some_and(|function| target.contains(function));
        let fit = 40 + if exact_function { 30 } else { 0 } + 10 * tags.len().min(2) as i32;
        let status = if evaluation.unresolved.is_empty() {
            "eligible"
        } else {
            "check_eligibility"
        };
        let score = (fit * 80 + 45) / 90;
        let card = json!({"id":role.id,"title":role.title,"location":role.location,"work_mode":role.work_mode,
            "countries":role.countries,"level":role.level,"employment_type":role.employment_type,"apply_url":role.apply_url,
            "eligibility":status,"unresolved":evaluation.unresolved,"evidence_id":role.evidence_id,"last_checked_at":role.last_seen_at});
        ranked.push(RoleMatch {
            company: role.company_id, role_id: role.id, role_evidence_id: role.evidence_id,
            work_evidence_id: role.work_evidence_id, score, eligibility: status, checked:role.last_seen_at,
            reason: format!("The posting and your confirmed work both reference {}.", tags.iter().map(|tag| tag.as_str()).collect::<Vec<_>>().join(", ")),
            features: json!({"overlap_tags":tags,"target_function":if exact_function {30} else {0},"fit":fit,"activity":0}),
            cards: vec![card],
        });
    }
    ranked.sort_by(|a, b| {
        a.eligibility
            .cmp(b.eligibility)
            .reverse()
            .then_with(|| b.score.cmp(&a.score))
            .then_with(|| b.checked.cmp(&a.checked))
            .then_with(|| a.role_id.cmp(&b.role_id))
            .then_with(|| a.work_evidence_id.cmp(&b.work_evidence_id))
    });
    let mut seen_roles = BTreeSet::new();
    let mut groups: BTreeMap<Uuid, RoleMatch> = BTreeMap::new();
    for item in ranked {
        if !seen_roles.insert(item.role_id) {
            continue;
        }
        match groups.entry(item.company) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(item);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                entry.get_mut().cards.extend(item.cards)
            }
        }
    }
    Ok(groups.into_values().collect())
}
