## Why
Choosing a model in the composer currently opens global configuration. A user cannot safely try a different account for one conversation. Pool creation currently requires leaving the app.

## What Changes
- Expose Models, Accounts and Pools as distinct destinations in Intelligence.
- Share selection between role settings, pool candidates and conversation input.
- Carry an optional model selection with existing versioned user input. Resolve it under Process authority and capture it with existing admission evidence. Preserve interactive /model persistence.

## Impact
Alan GUI, Agent Protocol, Agent Engine, Connection Service. Older Hosts reject unknown input fields. No credential or connection store schema change.
