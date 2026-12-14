# Transaction relay

The relay runs in `catalyst serve`. Scrape each replica's operator `/metrics`
endpoint and sum counters across replicas. Every label value below comes from
code; wallets, contracts, nonces and error messages are never labels.

| Family | Labels and meaning |
| --- | --- |
| `catalyst_relay_requests_total` | `result`: `ok`, `forwarded_error`, `not_sent`, `uncertain`, `rate_limited`. Counts handler responses, including recovered approval-request answers. A successful HTTP answer is not proof of chain settlement. |
| `catalyst_relay_request_duration_seconds` | Same `result`; elapsed handler seconds including validation and dispatch. The shared HTTP metrics also cover requests interrupted before a response. |
| `catalyst_relay_validation_total` | `reason`: `schema`, `sale_price`, `contract`, `transaction`, `wallet_quota`, `free_budget`, `gas_price`, `payment_rule`, `unavailable`, `other`; additional check diagnostics: `selector`, `nested`, `refused_method`, `self_relay`, `simulation`, `unsupported_target`, `unverifiable_target`, `audited_domain`, `invalid_signature`, `stale_nonce`, `future_nonce`, `untrusted_collection_code`, `nonce_mismatch`. A refusal can increment its check diagnosis and its response category; do not sum this family to count requests. |
| `catalyst_relay_refresh_total` | `source`: `address_list`, `relayer_accounts`, `broadcast_address`; `result`: `ok`/`error`. Counts actual source reads, including the bundled address list, rather than cache hits. No reads means no sample. |
| `catalyst_relay_dispatch_total` | `provider`: `oz`, `direct`, `upstream`; `result`: `started` and a terminal observed result. Local outcomes: `hash_observed`, `refused`, `failed_with_hash`, `timeout`, `error`. Upstream outcomes: `response_ok`, `response_error`, `error`. A started call without a terminal result may still be in flight or interrupted. |
| `catalyst_relay_dispatch_duration_seconds` | Same provider and terminal result as dispatch; seconds spent waiting for the provider, excluding validation. |
| `catalyst_relay_provider_events_total` | `provider`, `event`: observed `canceled`, `expired`, `failed` statuses from OZ and errors containing the standard insufficient-funds message (`no_balance`). These are observations, not chain-settlement or retry guarantees; repeated terminal observations can count twice. |

Use `sum(rate(catalyst_relay_requests_total{result="rate_limited"}[5m]))`
for client burst refusals and
`sum(rate(catalyst_relay_validation_total{reason=~"stale_nonce|future_nonce"}[5m]))`
for signing races. Address-source errors are
`sum by (source) (rate(catalyst_relay_refresh_total{result="error"}[5m]))`.
Dispatch timeouts and errors need investigation of the recorded transaction or
approval-request state before retrying; metrics cannot establish that a send
never reached the chain. Configure alerts against measured traffic and the
operator's availability targets; no production baseline is established here.
