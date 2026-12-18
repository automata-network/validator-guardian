# Migration Guide: SGX/IAS → TDX/atakit

This guide is for consumers of the secure-signer, validator, and guardian services who need to update their integrations after the migration from Intel SGX (EPID attestation via Intel IAS) to Intel TDX (session-based attestation via Automata atakit).

---

## Quick Summary

| What changed | Old | New |
|---|---|---|
| TEE platform | Intel SGX inside Occlum LibOS | Intel TDX Confidential VM |
| Attestation model | Per-request Intel IAS report | Per-request CVM Agent signature (session registered on-chain) |
| Identity anchor | `MRENCLAVE` + `MRSIGNER` in keygen responses | `workload_id` (atakit-measured hash) |
| Attestation verification | Parse Intel x509 chain locally | Call `SessionRegistry.verifySessionSignature()` on-chain |
| `AttestationEvidence` fields | `raw_report`, `signed_report`, `signing_cert` | `session_id`, `signature`, `session_public_key` |
| `BlsKeygenPayload` fields | `intel_report`, `intel_sig`, `intel_x509` | `session_id`, `attestation_signature`, `session_public_key` |
| `ValidateCustodyRequest` fields | `mrenclave`, `mrsigner`, `verify_remote_attestation` | `workload_id`, `verify_session` |
| Cloud platform | Azure DC-Series (SGX) | GCP c3-standard-4 (TDX) |
| Container runtime | Ubuntu 20.04 + Occlum + SGX runtime packages | Debian Bookworm-slim, pure Docker |
| Starting the service | `occlum run /bin/secure-signer <port>` | `docker compose up` or `secure-signer` binary directly |
| Key storage path | `./etc/keys/` (Occlum FS) | `./data/keys/` (encrypted disk volume) |
| Port configuration | CLI argument only | Env var (`SECURE_SIGNER_PORT`, `VALIDATOR_PORT`, `GUARDIAN_PORT`) or CLI arg |

---

## Breaking API Changes

### 1. `AttestationEvidence` — returned in `KeyGenResponse`

This type is embedded in the response to all four keygen endpoints:
- `POST /eth/v1/keygen/secp256k1` (secure-signer)
- `POST /eth/v1/keygen/bls` (secure-signer)
- `POST /eth/v1/keygen` (guardian)
- `POST /bls/v1/keygen` (validator) — returned inside `BlsKeygenPayload`

**Old shape:**

```json
{
  "pk_hex": "0x04...",
  "evidence": {
    "raw_report": "{\"id\":\"...\",\"timestamp\":\"...\",\"isvEnclaveQuoteStatus\":\"SW_HARDENING_NEEDED\",\"isvEnclaveQuoteBody\":\"...\"}",
    "signed_report": "<base64 RSA signature>",
    "signing_cert": "-----BEGIN CERTIFICATE-----\n...\n-----END CERTIFICATE-----\n"
  }
}
```

**New shape:**

```json
{
  "pk_hex": "0x04...",
  "evidence": {
    "session_id": "0x1234...",
    "signature": "0xabcd...",
    "session_public_key": "0x04ef..."
  }
}
```

**Migration:** Replace any code that reads `raw_report`, `signed_report`, or `signing_cert` from the `evidence` object with reads of `session_id`, `signature`, and `session_public_key`.

---

### 2. `BlsKeygenPayload` — returned by `POST /bls/v1/keygen` (validator)

**Old fields (removed):**

```json
{
  "intel_report": "{ IAS JSON body }",
  "intel_sig": "<base64 RSA signature>",
  "intel_x509": "-----BEGIN CERTIFICATE-----\n..."
}
```

**New fields:**

```json
{
  "session_id": "0x1234...",
  "attestation_signature": "0xabcd...",
  "session_public_key": "0x04ef..."
}
```

**Migration:** Rename the three fields in any code that serializes or deserializes `BlsKeygenPayload`. The semantic meaning is the same — they are the attestation evidence binding the BLS keygen to the workload identity — only the names and format have changed.

---

### 3. `ValidateCustodyRequest` — sent to `POST /guardian/v1/validate-custody`

**Old shape:**

```json
{
  "keygen_payload": { ... },
  "guardian_enclave_public_key": "0x04...",
  "mrenclave": "0xdd4678fd...",
  "mrsigner": "0xabcdef12...",
  "verify_remote_attestation": true,
  "validator_index": 42
}
```

**New shape:**

```json
{
  "keygen_payload": { ... },
  "guardian_enclave_public_key": "0x04...",
  "workload_id": "<atakit workload hash>",
  "verify_session": true,
  "validator_index": 42
}
```

**Migration:**

- Replace `mrenclave` + `mrsigner` (two separate fields) with a single `workload_id` field. The workload ID is the atakit-computed hash of the Docker image + measured config — it is the TDX equivalent of MRENCLAVE.
- Rename `verify_remote_attestation` → `verify_session`.

---

### 4. Guardian route bug fix — `GET /eth/v1/keygen` now works correctly

In the old SGX codebase, the guardian binary registered `POST /eth/v1/keygen` and `GET /eth/v1/keygen` as two separate route registrations on the same path. Axum silently dropped the POST, making the ETH keygen endpoint unreachable via POST.

This is fixed in this release. `POST /eth/v1/keygen` now correctly routes to the ETH key generation handler.

**Action required:** If your client was working around this bug (e.g., calling a different URL, or handling `405 Method Not Allowed`), remove the workaround.

---

## Unaffected Endpoints

The following endpoints have **no breaking changes** — their request and response shapes are identical:

| Endpoint | Service | Notes |
|---|---|---|
| `GET /upcheck` | all | Health check, unchanged |
| `GET /eth/v1/keystores` | secure-signer, validator | List BLS keys, unchanged |
| `GET /eth/v1/keygen/secp256k1` | secure-signer | List ETH keys, unchanged |
| `GET /api/v1/eth2/publicKeys` | validator | List BLS pubkeys for VC, unchanged |
| `POST /api/v1/eth2/sign/:bls_pk_hex` | secure-signer, validator | BLS signing, unchanged |
| `POST /api/v1/eth2/deposit` | secure-signer | Deposit signing, unchanged |
| `POST /guardian/v1/sign-exit` | guardian | Voluntary exit signing, unchanged |

---

## How to Verify Attestation (New)

### Old: Client-side Intel IAS verification

Previously, clients called `KeyGenResponse::validate_eth_ra(expected_mrenclave)` or `validate_bls_ra(expected_mrenclave)` which:

1. Parsed the PEM cert chain from `signing_cert`
2. Verified the CN of the signing cert was `"Intel SGX Attestation Report Signing"`
3. Verified the CN of the root CA was `"Intel SGX Attestation Report Signing CA"`
4. Verified the chain using an OpenSSL X.509 trust store
5. Base64-decoded `isvEnclaveQuoteBody` from the `raw_report` JSON
6. Parsed the 432-byte EPID quote binary
7. Extracted `MRENCLAVE` at bytes [112..144] and compared to the expected value
8. Extracted `REPORTDATA` at bytes [368..432] and verified the public key was embedded

### New: On-chain SessionRegistry verification

When `verifySession` is enabled, Guardian reconstructs the Validator keygen
payload and computes the Portal signing digest. It calls
`SessionRegistry.verifySessionSignature(sessionId, sessionKey, digest, signature)`
and checks the session's workload ID when the caller supplies an expected Validator ID.

Use the publisher, workload name and version to identify a registered workload.
Take the expected Validator ID from a trusted publication record. Do not accept
an ID supplied by the party presenting the session as proof of authorization.

The [local tests](testing.md) exercise these checks against a fork with emulated
hardware. Use a real GCP TDX session for production verification.

---

## Infrastructure and Deployment Changes

### Cloud platform

| | Old | New |
|---|---|---|
| Cloud | Azure DC-Series VMs | GCP c3-standard-4 (or any TDX-capable host) |
| SGX devices | `/dev/sgx/enclave`, `/dev/sgx/provision` — must be mounted into container | Not required — service runs as a standard process inside the TDX CVM |
| AESMD service | `/var/run/aesmd` socket must be mounted | Not required |

### Starting the service

**Old (inside Occlum container):**

```bash
# Inside the container
occlum run /bin/secure-signer 9001
```

**New (native binary or Emulator-generated Compose):**

```bash
# With Emulator running; see container/README.md for setup and limitations
just compose secure-signer up

# Or directly
./secure-signer               # uses SECURE_SIGNER_PORT env var or defaults to 9001
./validator                   # uses VALIDATOR_PORT env var or defaults to 3031
./guardian                    # uses GUARDIAN_PORT env var or defaults to 3031
```

### Port configuration

All three binaries now read their port from an environment variable first, falling back to the CLI argument, then the built-in default:

| Binary | Env var | CLI arg position | Default |
|---|---|---|---|
| `secure-signer` | `SECURE_SIGNER_PORT` | 1st arg | `9001` |
| `validator` | `VALIDATOR_PORT` | 1st arg | `3031` |
| `guardian` | `GUARDIAN_PORT` | 1st arg | `3031` |

Similarly, `GENESIS_FORK_VERSION` can be set via env var for all three binaries (hex string, e.g., `00000000`).

### Docker images

**Old:** Based on `ubuntu:20.04`. Required SGX/Occlum runtime packages:
```
libsgx-epid  libsgx-quote-ex  libsgx-dcap-ql  libsgx-urts
libsgx-uae-service  libsgx-dcap-default-qpl  occlum-runtime
```

**New:** Based on `debian:bookworm-slim`. Only requires:
```
ca-certificates  libssl3
```

All three services build from a single parameterized `container/Dockerfile` using `ARG BINARY_NAME`.

### Key storage path

Keys are no longer stored inside the Occlum filesystem. They are stored on the encrypted data disk volume mounted at `/data`:

| | Old path | New path |
|---|---|---|
| BLS keys | `./etc/keys/bls_keys/` | `./data/keys/bls_keys/` |
| ETH keys | `./etc/keys/eth_keys/` | `./data/keys/eth_keys/` |
| Slashing DB | `./etc/slashing/` | `./data/slashing/` |

In Docker, `/data` is mounted as a named volume (configured as an encrypted disk in `atakit.json`). Keys persist across container restarts.

**Action required:** If you are migrating an existing deployment with keys in `./etc/keys/`, copy the key files to the new paths before starting the new service.

---

## Deploying with atakit

The three service configs are under `container/`. See [workload instructions](../container/README.md) for atakit v0.8.3 and the format-18 release manifests targeting `automata-linux:v0.4.2`.

### Build a workload

```bash
# Run from the repository root.
atakit workload build -d . --file container/secure-signer/atakit-workload.toml -o build/workloads
atakit workload build -d . --file container/validator/atakit-workload.toml -o build/workloads
atakit workload build -d . --file container/guardian/atakit-workload.toml -o build/workloads
```

Inspect the resulting `.atawl` files with `atakit workload info`. The workload ID
depends on publisher, name and version. The registered policy binds the expected
measurements. Publish a fresh version after changing measured code or configuration.

### Deploy to GCP

Follow the [Hoodi publication](local-development.md#7-publish-the-workload-on-public-hoodi)
and [GCP deployment](local-development.md#9-deploy-the-workload-to-a-gcp-confidential-vm)
steps. Each service uses a separate `c3-standard-4` TDX instance and an encrypted
10 GB data disk. Each TOML sets the measured environment and grants Portal socket
access. Plan key and slashing history recovery before moving existing disks.

---

## Local Development and Testing

### Testing without TDX hardware

Use the current [local development guide](local-development.md) and Emulator.
The historical CVM Agent examples below do not describe the current Portal integration.

### Testing with a simulated CVM Agent

Use atakit's `sim-agent` to run a local mock CVM Agent that behaves like the real one (real session keys, real signatures — just not backed by TDX hardware):

```bash
# Terminal 1
atakit sim-agent   # starts mock CVM Agent on localhost:7999

# Terminal 2
cargo run --bin secure-signer   # or validator / guardian

# Verify keygen returns real session evidence
curl -X POST http://localhost:9001/eth/v1/keygen/secp256k1
```

The `CVM_AGENT_URL` env var (in `container/additional-data/env`) lets you point at a different agent endpoint.

---

## Migration Checklist

For each service you integrate with:

- [ ] **Keygen responses**: Update field names in `AttestationEvidence`: `raw_report` → `session_id`, `signed_report` → `signature`, `signing_cert` → `session_public_key`
- [ ] **BlsKeygenPayload**: Update field names: `intel_report` → `session_id`, `intel_sig` → `attestation_signature`, `intel_x509` → `session_public_key`
- [ ] **ValidateCustodyRequest**: Replace `mrenclave` + `mrsigner` with `workload_id`; rename `verify_remote_attestation` → `verify_session`
- [ ] **Attestation verification**: Replace local Intel cert chain + MRENCLAVE comparison with on-chain `SessionRegistry.verifySessionSignature()` call
- [ ] **Guardian POST /eth/v1/keygen**: Remove any workarounds for the old duplicate route bug — this endpoint now works correctly
- [ ] **Infrastructure**: Provision TDX-capable VMs (GCP c3-standard-4 or equivalent) instead of Azure DC-Series SGX VMs
- [ ] **Container startup**: Remove `--device /dev/sgx/enclave`, `--device /dev/sgx/provision`, `-v /var/run/aesmd` mounts — they are no longer needed
- [ ] **Port config**: Update deployment scripts to use `SECURE_SIGNER_PORT` / `VALIDATOR_PORT` / `GUARDIAN_PORT` env vars instead of CLI args, or confirm CLI args still work (they do, as fallback)
- [ ] **Key migration**: If migrating a live deployment, copy key files from `./etc/keys/` → `./data/keys/` before cutover
- [ ] **Client binary**: The `--mrenclave` flag in the `client` CLI is no longer meaningful — the attestation model has changed. Use `workload_id` from the atakit build output instead
