//! Includes generated Cursor protobuf types.
pub mod agent {
    #[allow(clippy::large_enum_variant)]
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/agent.v1.rs"));
    }
}

pub mod aiserver {
    pub mod v1 {
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct BidiRequestId {
            #[prost(string, tag = "1")]
            pub request_id: String,
        }

        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct BidiAppendRequest {
            #[prost(string, tag = "1")]
            pub data: String,
            #[prost(message, optional, tag = "2")]
            pub request_id: Option<BidiRequestId>,
            #[prost(int64, tag = "3")]
            pub append_seqno: i64,
            #[prost(bytes = "vec", tag = "4")]
            pub data_binary: Vec<u8>,
        }

        /// Commit message generation request. Only the fields the local
        /// generator consumes are decoded; credentials and heavyweight context
        /// fields are intentionally left to prost's unknown-field skipping.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct WriteGitCommitMessageRequest {
            #[prost(string, repeated, tag = "1")]
            pub diffs: Vec<String>,
            #[prost(string, repeated, tag = "2")]
            pub previous_commit_messages: Vec<String>,
            #[prost(message, optional, tag = "3")]
            pub explicit_context: Option<ExplicitContext>,
        }

        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct ExplicitContext {
            #[prost(string, tag = "1")]
            pub context: String,
            #[prost(string, optional, tag = "2")]
            pub repo_context: Option<String>,
        }

        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct WriteGitCommitMessageResponse {
            #[prost(string, tag = "1")]
            pub commit_message: String,
        }

        #[derive(Clone, Copy, PartialEq, ::prost::Message)]
        pub struct BidiAppendResponse {}

        /// `NetworkService/IsConnected` reply. The Cursor extension probes this
        /// ~10s after any slow request starts; a non-OK result is treated as
        /// "network disconnected" and aborts in-flight work (e.g. commit message
        /// generation) even while the model is still streaming, so it always
        /// answers as connected.
        #[derive(Clone, Copy, PartialEq, ::prost::Message)]
        pub struct IsConnectedResponse {}

        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct CustomErrorDetails {
            #[prost(string, tag = "1")]
            pub title: String,
            #[prost(string, tag = "2")]
            pub detail: String,
            #[prost(bool, optional, tag = "3")]
            pub allow_command_links_potentially_unsafe_please_only_use_for_handwritten_trusted_markdown:
                Option<bool>,
            #[prost(bool, optional, tag = "4")]
            pub is_retryable: Option<bool>,
            #[prost(bool, optional, tag = "5")]
            pub show_request_id: Option<bool>,
            #[prost(bool, optional, tag = "6")]
            pub should_show_immediate_error: Option<bool>,
        }

        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct ErrorDetails {
            #[prost(enumeration = "error_details::Error", tag = "1")]
            pub error: i32,
            #[prost(message, optional, tag = "2")]
            pub details: Option<CustomErrorDetails>,
            #[prost(bool, optional, tag = "3")]
            pub is_expected: Option<bool>,
        }

        pub mod error_details {
            #[derive(
                Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration,
            )]
            #[repr(i32)]
            pub enum Error {
                Unspecified = 0,
                CustomMessage = 29,
                ProviderError = 57,
                Internal = 59,
            }
        }

        /// `aiserver.v1.DashboardService/GetMe` local account subset (Cursor 3.33.34).
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct GetMeResponse {
            #[prost(string, tag = "1")]
            pub auth_id: String,
            #[prost(int32, tag = "2")]
            pub user_id: i32,
            #[prost(string, optional, tag = "3")]
            pub email: Option<String>,
            #[prost(string, optional, tag = "4")]
            pub first_name: Option<String>,
            #[prost(string, optional, tag = "5")]
            pub last_name: Option<String>,
            #[prost(string, optional, tag = "8")]
            pub created_at: Option<String>,
            #[prost(bool, optional, tag = "9")]
            pub is_enterprise_user: Option<bool>,
            #[prost(string, optional, tag = "11")]
            pub email_domain_type: Option<String>,
            #[prost(string, optional, tag = "12")]
            pub country: Option<String>,
            #[prost(string, optional, tag = "13")]
            pub profile_picture_url: Option<String>,
            #[prost(bool, optional, tag = "24")]
            pub has_individual_plan: Option<bool>,
            #[prost(string, optional, tag = "25")]
            pub membership_type: Option<String>,
        }

        /// `aiserver.v1.DashboardService/GetPlanInfo` response subset.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct GetPlanInfoResponse {
            #[prost(message, optional, tag = "1")]
            pub plan_info: Option<get_plan_info_response::PlanInfo>,
            #[prost(bool, tag = "3")]
            pub is_merged: bool,
        }

        pub mod get_plan_info_response {
            #[derive(
                Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration,
            )]
            #[repr(i32)]
            pub enum PlanOwner {
                Unspecified = 0,
                Stripe = 1,
                Apple = 2,
            }

            #[derive(
                Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration,
            )]
            #[repr(i32)]
            pub enum IncludedUsagePeriod {
                Unspecified = 0,
                Monthly = 1,
                Weekly = 2,
            }

            #[derive(
                Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration,
            )]
            #[repr(i32)]
            pub enum Standing {
                Unspecified = 0,
                PastDue = 1,
                Grace = 2,
                Expiring = 3,
                Canceled = 4,
                CanceledInTrial = 5,
            }

            #[derive(Clone, PartialEq, ::prost::Message)]
            pub struct PlanInfo {
                #[prost(string, tag = "1")]
                pub plan_name: String,
                #[prost(int32, tag = "2")]
                pub included_amount_cents: i32,
                #[prost(string, optional, tag = "3")]
                pub price: Option<String>,
                #[prost(int64, optional, tag = "4")]
                pub billing_cycle_end: Option<i64>,
                #[prost(enumeration = "PlanOwner", tag = "5")]
                pub plan_owner: i32,
                #[prost(enumeration = "IncludedUsagePeriod", tag = "6")]
                pub included_usage_period: i32,
                #[prost(int64, optional, tag = "7")]
                pub included_usage_resets_at: Option<i64>,
                #[prost(int64, optional, tag = "8")]
                pub cancels_at: Option<i64>,
                #[prost(int64, optional, tag = "9")]
                pub trial_ends_at: Option<i64>,
                #[prost(int64, optional, tag = "10")]
                pub grok_bot_trial_ends_at: Option<i64>,
                #[prost(enumeration = "Standing", tag = "11")]
                pub standing: i32,
                #[prost(int64, optional, tag = "12")]
                pub renews_at: Option<i64>,
                #[prost(int64, optional, tag = "13")]
                pub restore_by: Option<i64>,
            }
        }

        /// `aiserver.v1.DashboardService/IsOnNewPricing` response.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct IsOnNewPricingResponse {
            #[prost(bool, tag = "1")]
            pub is_on_new_pricing: bool,
            #[prost(bool, tag = "2")]
            pub is_opted_out: bool,
            #[prost(bool, tag = "3")]
            pub has_auto_spillover: bool,
            #[prost(int32, optional, tag = "4")]
            pub dashboard_user_id: Option<i32>,
            #[prost(bool, tag = "5")]
            pub has_tiered_self_serve_team_spillover: bool,
        }

        /// `aiserver.v1.DashboardService/GetCurrentBillingCycle` response.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct GetCurrentBillingCycleResponse {
            #[prost(int64, tag = "1")]
            pub start_date_epoch_millis: i64,
            #[prost(int64, tag = "2")]
            pub end_date_epoch_millis: i64,
        }

        /// `aiserver.v1.DashboardService/GetUserOrganizations` response subset.
        #[derive(Clone, Copy, PartialEq, ::prost::Message)]
        pub struct GetUserOrganizationsResponse {}

        /// `aiserver.v1.InAppAdService/GetNotices` response subset.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct GetNoticesResponse {
            #[prost(bool, tag = "3")]
            pub is_dev_override: bool,
            #[prost(bool, tag = "5")]
            pub preserve_extension_checks: bool,
        }

        /// `aiserver.v1.AnalyticsService/LogStatsigExposures` response.
        #[derive(Clone, Copy, PartialEq, ::prost::Message)]
        pub struct LogStatsigExposuresResponse {}

        /// `aiserver.v1.AnalyticsService/GetFirstWindowStatsigDecision` response.
        #[derive(Clone, PartialEq, ::prost::Message)]
        pub struct GetFirstWindowStatsigDecisionResponse {
            #[prost(string, tag = "1")]
            pub variant: String,
            #[prost(string, tag = "2")]
            pub reason: String,
        }

        /// `aiserver.v1.AvailableModelsResponse.ModelVendorId` enum (Cursor 3.33.34).
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, ::prost::Enumeration,
        )]
        #[repr(i32)]
        pub enum ModelVendorId {
            Unspecified = 0,
            Anthropic = 1,
            Openai = 2,
            Google = 3,
            Xai = 4,
            Moonshot = 5,
            Cursor = 6,
            Nvidia = 7,
            Zai = 8,
            Meta = 9,
            Deepseek = 10,
            Alibaba = 11,
            Mistral = 12,
        }
    }
}
