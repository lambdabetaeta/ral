---
verified_at_commit: 8d010598a55ff435145ff7cdbacd5dab1c00f143
verified_at_date: 2026-12-20
against: [design/effects-handlers, design/exec, design/pipelines]
---

# Handlers of algebraic effects: the calculus ral's handlers restrict

**Plotkin and Pretnar's handler calculus is built, like ral, on call-by-push-value, and its motivating examples are shell operations: `proc > /dev/null` and `yes | proc` are its §6.2. ral is its tail-resumptive, equation-free fragment, and the pipe they could not express is ral's primitive.**

An operation is an effect *constructor* and a handler an effect *deconstructor*: handling a computation is the unique homomorphism out of the free model into a programmer-supplied model of the effect theory. ral's side is [[design/effects-handlers|effects-handlers]].

## Correspondences

- **Operation versus interpretation.** Operations are syntax, the free-model monad interprets `F σ`, a handler supplies another model. ral's one effect, [[design/exec|exec]], is this picture with the OS as the ambient model: performing `git` is an operation of the free theory, the OS its default interpretation, `within [handlers: …]` a user-supplied remodelling.
- **Self-masking is the homomorphism's own scoping.** In the handling equation (§7), recursion through the continuation variables `zᵢ` re-wraps the continuation (deep). Operations in the clause body instead run outside the selected handler. In ral this is the handler prefix outside the matched frame: frames crossed while forwarding the operation do not scope its eventual clause ([[design/effects-handlers|effects-handlers]]).
- **Unhandled means forwarded.** The omitted clause defaults to `opₓ(xᵢ. zᵢ(xᵢ))`, re-perform and continue. ral searches outward for the first frame that handles the name; the host's base commands and program lookup supply the fallback ([[design/name-resolution|name-resolution]]).
- **Stream redirection is the shared example.** Their `{out_c(z) ↦ z, in(z) ↦ z(y)}` is `> /dev/null` plus `yes |` as one handler; ral's wrap-and-forward `within [handlers: [:, git: { |args| … }]]` has the same shape.

## Divergences

- **Only tail resumption.** Their clauses hold continuations as variables to invoke zero, once or many times; multi-shot is the point of several examples. A ral clause returns a value that is the implicit, exactly-once resumption, and there is no first-class `resume`, no Benton–Kennedy value clause and no parameter passing. The reason is in [[design/effects-handlers|effects-handlers]].
- **No correctness obligation, because the theory is free.** The paper separates handler definition from use so the meta-level can check that a handler's clauses respect the theory's equations, and flags thunks as the obstruction to merging the two calculi. ral takes the single-language alternative of their §9. The external-command theory has no equations, so **every clause set is a model** and a handler is an ordinary runtime lambda ([[invariants/a-handler-arm-has-its-positions-type|a-handler-arm-has-its-positions-type]]).
- **The pipe is not a handler.** They cannot express `t₁ | t₂` ("very much like that with the CCS parallel combinator") and leave it as the paper's principal open question. In ral the pipe is a primitive combinator whose content is operational, orthogonal to the handler stack ([[design/pipelines|pipelines]]).

## What ral could borrow

- **Parameter-passing handlers (§6.5), which need no continuations.** A handler threading a parameter across interceptions (their suppress-output-after-*N*-characters, timeout and input-redirection examples) degenerates in the tail-resumptive fragment to a clause `(args, param) → (result, param′)`, a stateful fold over the operation stream. ral's clauses keep no state between interceptions; this would add rate-limiting and replay-from-script mocks without a first-class `resume`.

Cite: Plotkin and Pretnar, *Handlers of Algebraic Effects*, **ESOP** 2009, [doi:10.1007/978-3-642-00590-9_7](https://doi.org/10.1007/978-3-642-00590-9_7). ral side: `docs/SPEC.md` §10.6.
