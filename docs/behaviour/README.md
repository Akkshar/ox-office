# Behaviour specs

Each file states one rule about how Word behaves, in our own words, so we can match it. The rules for writing them are in `../clean-room.md`.

## Template
```markdown
# <Behaviour name>
- Source: black-box | re-lab note #N (reviewed YYYY-MM-DD)
- Word build verified: <Application.Build>
- Oracle test: tools/oracle/cases/<name>.py

## Question
What exactly are we trying to match?

## Observed behaviour
The rule, as formulas, tables of measured values, and edge cases.

## Reproduction recipe
How to build the input document and what the oracle should report.

## Open questions
```
