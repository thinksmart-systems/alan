## ADDED Requirements

### Requirement: Cross-boot exchange requires independent owners

Keep routefs local to each boot. Cross-project exchanges SHALL carry only approved task material, evidence references, origin, destination, expiry and correlation identity. Both owners SHALL independently validate direction, scope and disclosure, including on return.

#### Scenario: A destination requests broader access
- **WHEN** B cannot resolve a reference sent by A
- **THEN** request a narrower disclosed input or explicit grant and withhold project memory, credentials and inherited mounts

#### Scenario: Permission expires before return
- **WHEN** B finishes after return authority expired
- **THEN** retain evidence at B, report unavailable status and prevent both result disclosure and automatic re-execution
