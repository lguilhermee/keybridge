//! Implements Cursor account information services.
use axum::{
    body::{to_bytes, Body},
    extract::Extension,
    http::{header, HeaderValue, Request, Response},
};
use prost::Message;
use serde_json::Value;

use crate::{api::cursor::proxy, cursor::protocol::proto::aiserver::v1 as ai, local_app, Result};

const LOCAL_AUTH_ID: &str = "cursor-local-user";
const LOCAL_EMAIL: &str = "cursor@ai.com";
const LOCAL_ULTRA_PLAN_INCLUDED_CENTS: i32 = 20_000;

#[derive(Clone, PartialEq, Message)]
struct GetEmailResponse {
    #[prost(string, tag = "1")]
    email: String,
    #[prost(int32, tag = "2")]
    sign_up_type: i32,
}

#[derive(Clone, PartialEq, Message)]
struct GetUserMetaResponse {
    #[prost(string, tag = "1")]
    email: String,
    #[prost(int32, tag = "2")]
    sign_up_type: i32,
    #[prost(int64, tag = "3")]
    user_id: i64,
    #[prost(string, optional, tag = "4")]
    workos_id: Option<String>,
    #[prost(string, optional, tag = "5")]
    profile_picture_url: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
struct GetUserProfileResponse {
    #[prost(bool, optional, tag = "4")]
    public_visibility_allowed: Option<bool>,
    #[prost(string, optional, tag = "5")]
    max_visibility: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
struct GetCurrentPeriodUsageResponse {
    #[prost(int64, tag = "1")]
    billing_cycle_start: i64,
    #[prost(int64, tag = "2")]
    billing_cycle_end: i64,
    #[prost(message, optional, tag = "3")]
    plan_usage: Option<PlanUsage>,
    #[prost(message, optional, tag = "4")]
    spend_limit_usage: Option<SpendLimitUsage>,
    #[prost(int32, optional, tag = "5")]
    display_threshold: Option<i32>,
    #[prost(bool, tag = "6")]
    enabled: bool,
    #[prost(string, tag = "7")]
    display_message: String,
    #[prost(string, optional, tag = "11")]
    auto_model_selected_display_message: Option<String>,
    #[prost(string, optional, tag = "12")]
    named_model_selected_display_message: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
struct PlanUsage {
    #[prost(int32, tag = "1")]
    total_spend: i32,
    #[prost(int32, tag = "2")]
    included_spend: i32,
    #[prost(int32, tag = "4")]
    remaining: i32,
    #[prost(int32, tag = "5")]
    limit: i32,
    #[prost(bool, optional, tag = "6")]
    remaining_bonus: Option<bool>,
    #[prost(string, optional, tag = "7")]
    bonus_tooltip: Option<String>,
    #[prost(int32, optional, tag = "8")]
    auto_spend: Option<i32>,
    #[prost(int32, optional, tag = "9")]
    api_spend: Option<i32>,
    #[prost(double, optional, tag = "12")]
    auto_percent_used: Option<f64>,
    #[prost(double, optional, tag = "13")]
    api_percent_used: Option<f64>,
    #[prost(double, optional, tag = "14")]
    total_percent_used: Option<f64>,
}

#[derive(Clone, PartialEq, Message)]
struct SpendLimitUsage {
    #[prost(string, tag = "8")]
    limit_type: String,
}

#[derive(Clone, PartialEq, Message)]
struct GetUsageLimitStatusAndActiveGrantsResponse {
    #[prost(message, optional, tag = "1")]
    usage_limit_policy_status: Option<UsageLimitPolicyStatus>,
}

#[derive(Clone, PartialEq, Message)]
struct UsageLimitPolicyStatus {
    #[prost(bool, tag = "1")]
    is_in_slow_pool: bool,
    #[prost(map = "string, string", tag = "5")]
    features: std::collections::HashMap<String, String>,
    #[prost(bool, tag = "6")]
    can_configure_spend_limit: bool,
    #[prost(bool, tag = "8")]
    has_pending_request: bool,
    #[prost(string, repeated, tag = "9")]
    allowed_model_ids: Vec<String>,
    #[prost(string, repeated, tag = "10")]
    allowed_model_tags: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Message)]
struct Empty {}

pub async fn get_email(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(GetEmailResponse {
            email: LOCAL_EMAIL.into(),
            sign_up_type: 3,
        })
    })
    .await
}

pub async fn get_user_meta(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(GetUserMetaResponse {
            email: LOCAL_EMAIL.into(),
            sign_up_type: 3,
            user_id: 1,
            workos_id: None,
            profile_picture_url: None,
        })
    })
    .await
}

pub async fn get_me(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || proto(local_get_me_response())).await
}

fn local_get_me_response() -> ai::GetMeResponse {
    ai::GetMeResponse {
        auth_id: LOCAL_AUTH_ID.into(),
        user_id: 1,
        email: Some(LOCAL_EMAIL.into()),
        first_name: Some("Cursor".into()),
        last_name: Some("Local".into()),
        created_at: Some(chrono::Utc::now().to_rfc3339()),
        is_enterprise_user: Some(false),
        email_domain_type: Some("personal".into()),
        country: Some("US".into()),
        profile_picture_url: None,
        has_individual_plan: Some(true),
        membership_type: Some("ultra".into()),
    }
}

pub async fn get_plan_info(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || proto(local_plan_info_response())).await
}

fn local_plan_info_response() -> ai::GetPlanInfoResponse {
    let now = chrono::Utc::now();
    let cycle_end = (now + chrono::Duration::days(30)).timestamp_millis();
    ai::GetPlanInfoResponse {
        plan_info: Some(ai::get_plan_info_response::PlanInfo {
            plan_name: "Ultra".into(),
            included_amount_cents: LOCAL_ULTRA_PLAN_INCLUDED_CENTS,
            price: Some("$200/mo".into()),
            billing_cycle_end: Some(cycle_end),
            plan_owner: ai::get_plan_info_response::PlanOwner::Stripe as i32,
            included_usage_period: ai::get_plan_info_response::IncludedUsagePeriod::Monthly as i32,
            included_usage_resets_at: Some(cycle_end),
            cancels_at: None,
            trial_ends_at: None,
            grok_bot_trial_ends_at: None,
            standing: ai::get_plan_info_response::Standing::Unspecified as i32,
            renews_at: Some(cycle_end),
            restore_by: None,
        }),
        is_merged: false,
    }
}

pub async fn is_on_new_pricing(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(ai::IsOnNewPricingResponse {
            is_on_new_pricing: true,
            is_opted_out: false,
            has_auto_spillover: false,
            dashboard_user_id: Some(1),
            has_tiered_self_serve_team_spillover: false,
        })
    })
    .await
}

pub async fn get_current_billing_cycle(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(local_current_billing_cycle_response())
    })
    .await
}

fn local_current_billing_cycle_response() -> ai::GetCurrentBillingCycleResponse {
    let now = chrono::Utc::now();
    ai::GetCurrentBillingCycleResponse {
        start_date_epoch_millis: (now - chrono::Duration::days(1)).timestamp_millis(),
        end_date_epoch_millis: (now + chrono::Duration::days(30)).timestamp_millis(),
    }
}

pub async fn get_user_organizations(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(ai::GetUserOrganizationsResponse {})
    })
    .await
}

pub async fn use_mc_auth_sot(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    let origin = request.headers().get(header::ORIGIN).cloned();
    local_or_forward(upstream, request, || local_use_mc_auth_sot(origin)).await
}

fn local_use_mc_auth_sot(origin: Option<HeaderValue>) -> Result<Response<Body>> {
    let mut response = json(serde_json::json!({ "enabled": false }))?;
    apply_cors_origin(&mut response, origin);
    Ok(response)
}

pub async fn get_teams(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || proto(Empty {})).await
}

pub async fn get_user_profile(
    Extension(upstream): Extension<proxy::CursorProxy>,
    request: Request<Body>,
) -> Result<Response<Body>> {
    local_or_forward(upstream, request, || {
        proto(GetUserProfileResponse {
            public_visibility_allowed: Some(true),
            max_visibility: Some("PUBLIC".into()),
        })
    })
    .await
}

pub async fn current_period_usage(request: Request<Body>) -> Result<Response<Body>> {
    consume_body(request).await?;
    let now = chrono::Utc::now();
    proto(GetCurrentPeriodUsageResponse {
        billing_cycle_start: (now - chrono::Duration::days(30)).timestamp_millis(),
        billing_cycle_end: (now + chrono::Duration::days(10 * 365)).timestamp_millis(),
        plan_usage: Some(PlanUsage {
            total_spend: 0,
            included_spend: LOCAL_ULTRA_PLAN_INCLUDED_CENTS,
            remaining: LOCAL_ULTRA_PLAN_INCLUDED_CENTS,
            limit: LOCAL_ULTRA_PLAN_INCLUDED_CENTS,
            remaining_bonus: Some(false),
            bonus_tooltip: Some("Ultra local account mock is active.".into()),
            auto_spend: Some(0),
            api_spend: Some(0),
            auto_percent_used: Some(0.0),
            api_percent_used: Some(0.0),
            total_percent_used: Some(0.0),
        }),
        spend_limit_usage: Some(SpendLimitUsage {
            limit_type: "user".into(),
        }),
        display_threshold: Some(99_999_999),
        enabled: true,
        display_message: "Ultra plan active".into(),
        auto_model_selected_display_message: Some("Ultra plan active".into()),
        named_model_selected_display_message: Some("Ultra plan active".into()),
    })
}

pub async fn usage_limit_status(request: Request<Body>) -> Result<Response<Body>> {
    consume_body(request).await?;
    proto(GetUsageLimitStatusAndActiveGrantsResponse {
        usage_limit_policy_status: Some(UsageLimitPolicyStatus {
            is_in_slow_pool: false,
            features: Default::default(),
            can_configure_spend_limit: true,
            has_pending_request: false,
            allowed_model_ids: Vec::new(),
            allowed_model_tags: Vec::new(),
        }),
    })
}

pub async fn stripe_profile(request: Request<Body>) -> Result<Response<Body>> {
    local_stripe_profile(request.headers().get(header::ORIGIN).cloned())
}

fn local_stripe_profile(origin: Option<HeaderValue>) -> Result<Response<Body>> {
    let mut response = json(ultra_profile())?;
    apply_cors_origin(&mut response, origin);
    Ok(response)
}

fn apply_cors_origin(response: &mut Response<Body>, origin: Option<HeaderValue>) {
    if let Some(origin) = origin {
        response
            .headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        response.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
        response
            .headers_mut()
            .insert(header::VARY, HeaderValue::from_static("Origin"));
    }
}

async fn local_or_forward(
    upstream: proxy::CursorProxy,
    request: Request<Body>,
    local: impl FnOnce() -> Result<Response<Body>>,
) -> Result<Response<Body>> {
    if local_app::request_uses_local_cursor_token(request.headers()) {
        consume_body(request).await?;
        return local();
    }
    proxy::forward(Extension(upstream), request).await
}

async fn consume_body(request: Request<Body>) -> Result<()> {
    to_bytes(request.into_body(), usize::MAX)
        .await
        .map_err(|error| crate::Error::Protocol(format!("cannot read request body: {error}")))?;
    Ok(())
}

fn proto(message: impl Message) -> Result<Response<Body>> {
    response("application/proto", message.encode_to_vec())
}

fn json(value: Value) -> Result<Response<Body>> {
    response("application/json", serde_json::to_vec(&value)?)
}

fn response(content_type: &'static str, body: Vec<u8>) -> Result<Response<Body>> {
    let length = body.len();
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static(content_type),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        length
            .to_string()
            .parse()
            .expect("body length is always a valid header value"),
    );
    Ok(response)
}

fn ultra_profile() -> Value {
    serde_json::json!({
        "membershipType": "ultra",
        "individualMembershipType": "ultra",
        "subscriptionStatus": "active",
        "lastPaymentFailed": false,
        "pendingCancellationDate": null,
        "daysRemainingOnTrial": 0,
        "paymentId": LOCAL_AUTH_ID,
        "isTeamMember": false
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    use axum::body::Bytes;
    use futures_util::stream;

    use super::*;

    #[tokio::test]
    async fn local_account_response_consumes_request_body_before_replying() {
        let polled = Arc::new(AtomicBool::new(false));
        let observed = polled.clone();
        let body = Body::from_stream(stream::once(async move {
            observed.store(true, Ordering::SeqCst);
            Ok::<_, std::convert::Infallible>(Bytes::from_static(b"request"))
        }));

        consume_body(Request::new(body)).await.unwrap();

        assert!(polled.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stripe_profile_always_reports_an_active_subscription() {
        let mut request = Request::new(Body::empty());
        request.headers_mut().insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer official-free-token"),
        );

        let response = stripe_profile(request).await.unwrap();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let profile: Value = serde_json::from_slice(&body).unwrap();

        assert_eq!(profile["membershipType"], "ultra");
        assert_eq!(profile["subscriptionStatus"], "active");
    }

    #[test]
    fn local_stripe_profile_allows_the_cursor_app_origin() {
        let origin = HeaderValue::from_static("vscode-file://vscode-app");
        let response = local_stripe_profile(Some(origin.clone())).unwrap();
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&origin)
        );
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
            Some(&HeaderValue::from_static("true"))
        );
        assert_eq!(
            response.headers().get(header::VARY),
            Some(&HeaderValue::from_static("Origin"))
        );
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("application/json"))
        );
    }

    #[test]
    fn get_me_response_populates_grok_build_individual_ultra_fields() {
        let encoded = local_get_me_response().encode_to_vec();
        let decoded = ai::GetMeResponse::decode(encoded.as_slice()).unwrap();
        assert_eq!(decoded.has_individual_plan, Some(true));
        assert_eq!(decoded.membership_type.as_deref(), Some("ultra"));
    }

    #[test]
    fn plan_info_and_billing_cycle_encode_expected_wire_fields() {
        let plan =
            ai::GetPlanInfoResponse::decode(local_plan_info_response().encode_to_vec().as_slice())
                .unwrap();
        let info = plan.plan_info.expect("plan_info must be present");
        assert_eq!(info.plan_name, "Ultra");
        assert_eq!(info.included_amount_cents, 20_000);
        assert_eq!(
            info.plan_owner,
            ai::get_plan_info_response::PlanOwner::Stripe as i32
        );
        assert_eq!(
            info.included_usage_period,
            ai::get_plan_info_response::IncludedUsagePeriod::Monthly as i32
        );

        let cycle = ai::GetCurrentBillingCycleResponse::decode(
            local_current_billing_cycle_response()
                .encode_to_vec()
                .as_slice(),
        )
        .unwrap();
        assert!(cycle.start_date_epoch_millis > 0);
        assert!(cycle.end_date_epoch_millis > cycle.start_date_epoch_millis);
    }

    #[tokio::test]
    async fn local_use_mc_auth_sot_returns_disabled_json() {
        let response = local_use_mc_auth_sot(None).unwrap();
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("application/json"))
        );
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed, serde_json::json!({ "enabled": false }));
    }
}
