## ADDED Requirements

### Requirement: Compose personal methods in a running Alan

Alan SHALL let a person or Agent inspect, propose and evaluate named pure
definitions over explicit values. A saved composition SHALL be callable by
another definition without a rebuild, a special prompt or a new UI control.

#### Scenario: Reuse a derived value

- **WHEN** I name a predicate after installation, filter a collection with it and call that selection from another method
- **THEN** I can inspect the source and dependency identities and run the new method on fresh inputs offline
- **AND** evaluating a document grants no access to any underlying source

#### Scenario: Refuse an unsafe or incompatible proposal

- **WHEN** a reference is missing or cyclic, an input is incompatible, a bound is exceeded or an example fails
- **THEN** Alan identifies the problem without accepting the proposal or changing the original work

#### Scenario: Choose a method locally

- **WHEN** I preview a new method in a compatible desktop use
- **THEN** I can compare the result and choose its scope before accepting
- **AND** changed inputs or preferences invalidate the pending comparison
- **AND** I can recover the previous selection and a denied observation cannot cause a partial reorder
