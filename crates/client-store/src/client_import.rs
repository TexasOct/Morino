//! Transport validation for the daemon's versioned client migration artifact.
//! The document codec and local persistence policy belong to the App, not IPC.

use octarium_api::BackendId;
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    registry::{
        CLIENT_IMPORT_FORMAT, MAX_CLIENT_IMPORT_BYTES, OPERATION_CLIENT_IMPORT, WireClientImport,
    },
};

use octarium_client_ipc::request::{RequestError, Requests};

/// Fetch an opaque backend-bound migration artifact on the supplied lane.
pub fn fetch(requests: &Requests, backend: &BackendId) -> Result<Vec<u8>, RequestError> {
    let artifact = requests.call(
        OPERATION_CLIENT_IMPORT,
        serde_json::json!({"schema": WIRE_SCHEMA_VERSION}),
    )?;
    validate_import(artifact, backend)
}

pub async fn fetch_async(
    requests: &Requests,
    backend: &BackendId,
) -> Result<Vec<u8>, RequestError> {
    let artifact = requests
        .call_async(
            OPERATION_CLIENT_IMPORT,
            serde_json::json!({"schema": WIRE_SCHEMA_VERSION}),
        )
        .await?;
    validate_import(artifact, backend)
}

fn validate_import(
    artifact: WireClientImport,
    backend: &BackendId,
) -> Result<Vec<u8>, RequestError> {
    if !octarium_wire::schema_is_supported(artifact.schema)
        || artifact
            .backend
            .to_api()
            .map_err(|error| RequestError::Closed(error.to_string()))?
            != *backend
        || artifact.format != CLIENT_IMPORT_FORMAT
        || artifact.bytes.len() > MAX_CLIENT_IMPORT_BYTES
    {
        return Err(RequestError::Closed(
            "Daemon returned an incompatible client migration artifact".into(),
        ));
    }
    Ok(artifact.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact() -> (BackendId, WireClientImport) {
        let backend = BackendId::parse("settings-import").unwrap();
        let artifact = WireClientImport {
            schema: WIRE_SCHEMA_VERSION,
            backend: octarium_wire::ids::WireBackendId::from_api(&backend),
            format: CLIENT_IMPORT_FORMAT.into(),
            bytes: b"opaque client document".to_vec(),
        };
        (backend, artifact)
    }

    #[test]
    fn validates_envelope_without_interpreting_the_document() {
        let (backend, artifact) = artifact();
        let bytes = artifact.bytes.clone();
        assert_eq!(validate_import(artifact, &backend).unwrap(), bytes);
    }

    #[test]
    fn rejects_foreign_schema_backend_format_and_oversized_artifacts() {
        let (backend, good) = artifact();
        let mut schema = good.clone();
        schema.schema += 1;
        let mut identity = good.clone();
        identity.backend.value = "foreign".into();
        let mut malformed = good.clone();
        malformed.backend.value = String::new();
        let expected = malformed.backend.to_api().unwrap_err().to_string();
        assert!(matches!(validate_import(malformed, &backend),
            Err(RequestError::Closed(detail)) if detail == expected));
        let mut format = good.clone();
        format.format = "wrong".into();
        let mut size = good;
        size.bytes = vec![0; MAX_CLIENT_IMPORT_BYTES + 1];
        for artifact in [schema, identity, format, size] {
            assert!(validate_import(artifact, &backend).is_err());
        }
    }
}
