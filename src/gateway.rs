use std::sync::Arc;

use async_trait::async_trait;
use larder::{ApprovalBroker, ApprovalDecision, ApprovalRequest, CancellationToken};

/// Presents approval requests to the host.
///
/// The default implementation forwards requests to the WebView and waits for
/// [`commands::respond_approval`](crate::commands). Hosts that prefer a native
/// dialog can supply their own gateway with
/// [`LarderBuilder::approval_gateway`](crate::LarderBuilder::approval_gateway).
#[async_trait]
pub trait ApprovalGateway: Send + Sync {
    /// Returns `true` to approve, `false` to reject.
    ///
    /// Implementations must fail closed: a dropped or unavailable UI rejects.
    async fn approve(&self, request: &ApprovalRequest) -> bool;
}

/// Adapts an [`ApprovalGateway`] to larder's [`ApprovalBroker`] contract.
pub struct GatewayApprovalBroker {
    gateway: Arc<dyn ApprovalGateway>,
    cancel: Option<CancellationToken>,
}

impl GatewayApprovalBroker {
    pub fn new(gateway: Arc<dyn ApprovalGateway>) -> Self {
        Self {
            gateway,
            cancel: None,
        }
    }

    /// Rejects requests whenever the owning session has been cancelled.
    ///
    /// This closes the race where a job from a cancelled session reaches its
    /// approval step after the replacement session has started.
    pub fn with_cancel(gateway: Arc<dyn ApprovalGateway>, cancel: CancellationToken) -> Self {
        Self {
            gateway,
            cancel: Some(cancel),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|cancel| cancel.is_cancelled())
    }
}

#[async_trait]
impl ApprovalBroker for GatewayApprovalBroker {
    async fn request(&self, request: ApprovalRequest) -> ApprovalDecision {
        if self.cancelled() {
            return ApprovalDecision::Reject;
        }

        let approved = self.gateway.approve(&request).await;

        if self.cancelled() {
            return ApprovalDecision::Reject;
        }

        if approved {
            ApprovalDecision::Approve
        } else {
            ApprovalDecision::Reject
        }
    }
}
