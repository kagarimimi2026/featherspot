//! Network recovery stub on Android.

use crate::{Feature, Unsupported};

pub async fn reconnected() -> Result<(), Unsupported> {
    Err(Unsupported(Feature::NetworkRecovery))
}
