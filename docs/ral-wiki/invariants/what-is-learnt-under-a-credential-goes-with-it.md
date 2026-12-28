# What is learnt under a credential goes with it

**What a service has said to a credential (its listing of models, the reading of its meter, the holds its refusals name) is kept on that credential alone, so nothing learnt under one outlives it.**

## Why

- An account's id is only a name: a key account has its service's and a declared endpoint its own, and neither changes when the key or the address does. A map under it goes on answering for a key that has been replaced: a model refused as unlisted, a request held for an hour, by what was true of another.
- An answer can arrive after the change. Filed under the credential it was given to, it reaches only who asked.
- To clear the maps at each change is one more thing to keep in step, and does not stop a late answer.

## Where

- `Credential` in `exarch/src/provider/credential.rs` holds the `AccountReading` of `exarch/src/provider/account_reading.rs`; `AccountCredentials` replaces a credential whole and never edits one.
- `Provider::complete` takes the credential in each attempt, and checks and settles on that one. `ModelCatalog::listing` in `exarch/src/provider/models.rs` keeps a listing on the credential it was fetched under, and writes the disk only if the account still holds that one; the disk is read once, at the start, for an address that has not changed. It names no credential, so a key changed between two launches is offered the old one's listing until it is asked afresh and answers.
- Pinned by `a_hold_stays_with_the_key_it_was_said_to`, `a_listing_goes_with_the_key_it_was_asked_under`, and `disk_cache_serves_a_fresh_entry_and_refetches_a_stale_one` in `exarch/tests/integration/model_cache.rs`.

## See also

[[design/providers|providers]], [[internals/provider-fault-recovery|provider-fault-recovery]], [[map/exarch/provider|provider map]].
