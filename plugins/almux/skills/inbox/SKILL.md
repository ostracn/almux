---
name: inbox
description: Show mailbox blockers, updates and agent questions.
---

Call mcp__almux-mailbox__inbox. Default to the current profile. Set allProfiles only if the user explicitly asks for all profiles. Group owner questions first, then unread updates, then agent-to-agent questions. Show ID, profile, originating session, feature, role, age and message. Count distinct blocked sessions. Check pending for answers to this session. Show their IDs and answers and acknowledge only after receiving them. Use before to paginate.
