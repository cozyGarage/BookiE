#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use bookie_core::{DatabaseDriver, DriverError, TlsMode};
use bookie_driver_tls_tests::DriverTlsFixture;

use drivers_redis::RedisDriver;

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn refused_redis_authentication_does_not_expose_credentials() {
    let fixture = DriverTlsFixture::from_env();
    let marker = "wrong-password-marker-4805";
    for mut options in [
        fixture.redis_plaintext(),
        fixture.redis(TlsMode::VerifyFull, Some(fixture.ca_cert.clone())),
    ] {
        RedisDriver
            .connect(options.clone())
            .await
            .expect("valid credentials connect");
        let scheme = if options.tls.mode == TlsMode::Disabled {
            "redis"
        } else {
            "rediss"
        };
        let uri = format!("{scheme}://:{marker}@{}:{}/0", options.host, options.port);
        options.password = secrecy::SecretString::new(marker.to_owned().into());
        let error = match RedisDriver.connect(options).await {
            Ok(_) => panic!("wrong credentials must be refused"),
            Err(error) => error,
        };
        assert!(matches!(error, DriverError::AuthFailed), "{error:?}");
        for rendered in [error.to_string(), format!("{error:?}")] {
            assert!(!rendered.contains(marker));
            assert!(!rendered.contains(&uri));
        }
    }
}

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn a_verifying_mode_connects_with_the_fixture_authority() {
    let fixture = DriverTlsFixture::from_env();
    let options = fixture.redis(TlsMode::VerifyFull, Some(fixture.ca_cert.clone()));
    let connection = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match RedisDriver.connect(options.clone()).await {
                Ok(connection) => break connection,
                Err(DriverError::ConnectionRefused) => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                Err(error) => panic!("verified Redis TLS connection failed: {error:?}"),
            }
        }
    })
    .await
    .expect("Redis TLS fixture must accept connections within 30 seconds");
    connection.ping().await.expect("a verified session must be usable");
}

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn a_plaintext_mode_is_refused_by_a_tls_only_server() {
    let fixture = DriverTlsFixture::from_env();
    let accepted = fixture.redis(TlsMode::VerifyFull, Some(fixture.ca_cert.clone()));
    let rejected = fixture.redis(TlsMode::Disabled, None);
    bookie_driver_tls_tests::assert_connection_rejected(&RedisDriver, accepted, rejected).await;
}

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn verifying_modes_reject_an_ip_endpoint_absent_from_the_certificate() {
    let fixture = DriverTlsFixture::from_env();
    for mode in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
        let options = fixture.redis(mode, Some(fixture.ca_cert.clone()));
        bookie_driver_tls_tests::assert_endpoint_identity_rejected(&RedisDriver, options).await;
    }
}

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn a_verifying_mode_without_an_authority_is_refused() {
    let fixture = DriverTlsFixture::from_env();
    for mode in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
        let accepted = fixture.redis(mode, Some(fixture.ca_cert.clone()));
        let rejected = fixture.redis(mode, None);
        bookie_driver_tls_tests::assert_certificate_rejected(&RedisDriver, accepted, rejected).await;
    }
}

#[tokio::test]
#[ignore = "requires the driver tls fixture"]
async fn a_verifying_mode_naming_the_wrong_authority_is_refused() {
    let fixture = DriverTlsFixture::from_env();
    for mode in [TlsMode::VerifyCa, TlsMode::VerifyFull] {
        let accepted = fixture.redis(mode, Some(fixture.ca_cert.clone()));
        let rejected = fixture.redis(mode, Some(fixture.other_ca_cert.clone()));
        bookie_driver_tls_tests::assert_certificate_rejected(&RedisDriver, accepted, rejected).await;
    }
}
