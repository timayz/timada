//! The bucket of an S3-compatible service the nodes keep the pictures in,
//! when the configuration names one (`[media.bucket]`).
//!
//! The service is asked by path (`<endpoint>/<bucket>/<tenant>/400/<id>.webp`),
//! which every one of them answers, and signed for with the key of the
//! configuration alone: nothing is read from the environment or from the
//! machine the node runs on.
//!
//! A bucket that does not answer is not waited for: an upload is refused
//! within its request's time, and sent again by whoever gave it.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use object_store::aws::AmazonS3Builder;
use object_store::{ClientOptions, ObjectStore, RetryConfig};

use crate::config::BucketConfig;

/// How long the bucket gets to take a connection, and to answer a request:
/// a rendition is two megabytes at most.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(20);

/// How many times a request the bucket failed is made again, and how long
/// all of them may take together.
const RETRIES: usize = 2;
const RETRY_TIMEOUT: Duration = Duration::from_secs(20);

/// The bucket `config` names. Nothing is asked of it yet: one that cannot
/// be reached refuses the pictures as they are given.
pub fn open(config: &BucketConfig) -> anyhow::Result<Arc<dyn ObjectStore>> {
    let mut bucket = AmazonS3Builder::new()
        .with_bucket_name(&config.name)
        .with_region(&config.region)
        .with_access_key_id(&config.access_key_id)
        .with_secret_access_key(&config.secret_access_key)
        .with_virtual_hosted_style_request(false)
        .with_retry(RetryConfig {
            max_retries: RETRIES,
            retry_timeout: RETRY_TIMEOUT,
            ..RetryConfig::default()
        })
        .with_client_options(
            ClientOptions::new()
                .with_connect_timeout(CONNECT_TIMEOUT)
                .with_timeout(TIMEOUT),
        );
    if let Some(endpoint) = &config.endpoint {
        bucket = bucket
            .with_endpoint(endpoint)
            .with_allow_http(endpoint.starts_with("http://"));
    }
    let bucket = bucket
        .build()
        .context("cannot use the bucket of the pictures (media.bucket)")?;
    Ok(Arc::new(bucket))
}
