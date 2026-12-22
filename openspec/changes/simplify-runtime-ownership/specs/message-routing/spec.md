## REMOVED Requirements

### Requirement: Cross-workstream handoffs route through Root over routefs with loop bounds
**Reason**: The mounted service delivers messages. No production loop consumes them to dispatch siblings or surface automatic escalations.
**Migration**: Use the routefs Root port, log and dead-letter port for delivery evidence. Start any target work separately under current authority.

## ADDED Requirements

### Requirement: Bounded routefs handoff delivery to Root
With the workstream rules installed, routefs SHALL deliver typed handoffs sent to `/mnt/route/send` to the Root port and record delivery in `/mnt/route/log`. A suggested target SHALL confer no authority and SHALL NOT trigger automatic sibling execution. Root may separately dispatch under the target's own grants and budget.

#### Scenario: A focused stream suggests a target
- **WHEN** stream A sends a valid `reroute_request` suggesting stream B
- **THEN** the Root port and log contain the request including the suggestion
- **AND** delivery does not start stream B

#### Scenario: A handoff exceeds the loop bound
- **WHEN** a typed message carries `hop_count > 2`
- **THEN** routefs records delivery to `dead-letter` and bypasses the Root port

#### Scenario: Dispatch does not transfer authority
- **WHEN** Root separately dispatches a task to stream B
- **THEN** stream B executes under its own validated Host Mount grants and task budget without inheriting extra privileges from stream A
