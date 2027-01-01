session-composer-placeholder = Enter instructions, or @ to reference a file…
session-empty-open-menu = Open menu
session-empty-menu-hint = Create a session or pick a preset from the menu
session-composer-queue-placeholder = Enter a message to queue…
session-extension-response-placeholder = Your response
session-extension-disconnected = Disconnected. Reply was not sent.
session-error-state-changed = The session state changed. Please try again.
session-error-disconnected = Connection interrupted. Wait for reconnection or try again.
session-error-auth-required = Sign in to the agent again and retry.
session-error-resume-unavailable = This session could not be restored. You can still view its history or start a new session.
session-error-unknown-outcome = Could not confirm whether the previous action ran. Check the session history before retrying.
session-error-busy = The session is busy. Wait a moment and try again.
session-error-timeout = The operation timed out. Check the session state and try again.
session-error-stopping = The session is stopping. Wait for it to finish.
session-model-select = Choose model: { $model }
session-agent-select = Choose agent
session-model-search = Search provider, model ID or name
session-models-no-match = No matching models.
session-thinking-select = Choose thinking level: { $level }
session-context-title = Context usage
session-context-used-label = Used
session-context-window-label = Window
session-context-remaining-label = Remaining
session-context-unavailable = Context usage has not been reported.
session-settings-connect = Connect
session-settings-connecting = Connecting…
session-stop-accessibility = Stop active work
session-stop-clears-queue-hint = Stop active work and clear pending queue
session-confirm-close-title = Stop and close “{ $title }”?
session-confirm-close-detail = This session still has active work running. Closing the tab stops the current run; saved conversation history stays intact.
session-deferred-send-hint = Will send when this turn ends.
session-compact-unsupported = This session does not support context compaction. Your draft and attachments are retained.
session-send-accessibility = Send prompt
session-message-sending = Sending…
session-message-failed = Failed to send
session-message-unknown-outcome = Delivery uncertain
session-message-retry = Retry
session-message-resend = Resend
session-message-edit = Edit
session-message-dismiss = Dismiss
session-queue-add = Add message to queue
session-queue-clear = Clear
session-queue-edit = Edit queued message
session-queue-delete = Delete queued message
session-queue-steer-now = Steer now
session-queue-move-up = Move up
session-queue-move-down = Move down
session-queue-resume = Resume
session-queue-paused = Queue paused. Continue when you are ready.
session-queue-paused-failed = Previous turn failed. Queue paused.
session-queue-paused-settings-changed = Settings changed. Resume to continue with current settings.
session-queue-paused-cancelled = Previous turn was cancelled. Queue paused.
session-queue-paused-refused = A queued message was refused. Queue paused.
session-queue-paused-stopped = Queue paused after stop.
session-decline = Decline
session-submit = Submit
session-extension-pending = Sending response…
session-extension-accepted = Response accepted. Waiting for the request to close.
session-extension-unknown = Response outcome is unknown. It will not be submitted again; wait for the current request to settle.
session-extension-refused-reason = Response refused: { $reason }
session-extension-transition-pending = Session transition is pending; responses are disabled.
session-extension-expires = Expires in { $count } s.
session-extension-request = Extension request
session-jump-latest = Jump to latest
sessions-open = Open session { $title } · { $state }
sessions-untitled = Untitled session
composer-agent-settings = Agent settings
composer-permission-title = Permission
composer-retry-connection = Retry connection
composer-loading-choices = Loading…
composer-loading-draft = Loading local draft…
composer-saving-draft = Saving local draft…
composer-outcome-unknown = Outcome unknown · sending is blocked; original draft retained
composer-input-refused = Input refused: { $reason } · remove attachments or edit the draft
composer-disconnected-saving = Disconnected · saving draft locally…
composer-disconnected-saved = Disconnected · draft saved locally; send once reconnected
composer-opening-retained = Opening retained session · sending is unavailable
composer-awaiting-receipt = Awaiting the original delivery receipt · you can continue editing
composer-opening-unexpected = Unexpected session opening receipt · select again to retry opening
composer-opening-refused = Session opening refused. Select again to retry opening. { $reason }
composer-receipt-unexpected = Unexpected receipt · outcome unknown; do not resend
composer-foreign-request = Foreign request identity · outcome unknown; do not resend
composer-payload-mismatch = Local draft receipt did not match the committed payload
composer-save-blocked = Local draft is not saved; sending blocked. { $reason }
composer-receipt-unreadable = Original receipt cannot be read. Draft retained; do not resend. { $reason }
composer-delivery-unknown = Delivery outcome unknown. Draft retained; do not resend. { $reason }
composer-delivery-refused = Delivery refused. Draft retained. { $reason }
composer-draft-receipt-unreadable = Original local draft receipt unreadable; retaining its observer and immutable transaction. { $reason }
workspace-close-count-sessions = { $count } running session(s)
shell-create-session = Create session
shell-add-session = Session
navigator-host-connection-closed = Connection interrupted. Reconnecting automatically, or reconnect manually.
navigator-pair-connect-host = Connect to host
notice-stop-and-close = Stop and Close
subagents-detail-role = Role
subagents-detail-source = From
subagents-detail-model = Model
subagents-detail-provider = Provider
subagents-detail-thinking = Thinking (recorded)
subagents-detail-context = Context usage
subagents-owner-unavailable = This conversation is unavailable. Choose another conversation to read its agents.
subagents-stream-unavailable = This agent’s conversation history is currently unavailable.
subagents-task = Task
subagents-transcript = Transcript
subagents-output = Output
subagents-raw = Raw data
subagents-refresh = Refresh inspection
subagents-absent = No attributable content is available for this view.
subagents-stale = This inspection is retained from an earlier status. Refresh to check again.
subagents-disconnected = Disconnected
subagents-last-known = Last known
subagents-partial-coverage = Some runs may be missing from this view.
subagents-history-unavailable = Run history could not be saved or restored.
subagents-truncated = The extension truncated this content.
subagents-unavailable = Inspection unavailable: { $reason }
subagents-omitted = Snapshot is bounded: { $runs } omitted run(s), { $children } omitted child node(s). Visible nodes do not establish total progress.
subagents-queued = Queued
subagents-running = Running
subagents-needs-attention = Needs attention
subagents-complete = Complete
subagents-failed = Failed
subagents-partial = Partial
subagents-paused = Paused
subagents-stopped = Stopped
subagents-rejected = Rejected
subagents-kind-subagent = Agent
subagents-kind-workflow = Workflow
subagents-kind-step = Step
subagents-kind-host = Monitor
subagents-turns = { $count ->
    [one] { $count } turn
   *[other] { $count } turns
    }
subagents-tools = { $count ->
    [one] { $count } tool
   *[other] { $count } tools
    }
subagents-snapshot-unavailable = Subagent status is unavailable.
subagents-expand = Expand { $name }
subagents-collapse = Collapse { $name }
subagents-inspect = Inspect
subagents-evidence-notice = Bounded producer evidence · not a complete child conversation
subagents-saved-notice = Saved evidence · no inspection or command authority
subagents-observation-summary = Observation revision { $id } · modes: { $kind } · limitations: { $reason }
subagents-observation-omitted = Observation omitted: { $runs } roots, { $children } nodes, { $count } history entries · reported active executions: { $number }
subagents-reported-elapsed = Reported elapsed: { $duration } s
subagents-updated-at = Updated at: { $value }
subagents-activity = Activity: { $state }
subagents-last-activity = Last activity at: { $value }
subagents-tool-started = Tool started at: { $value }
subagents-host = Monitor: { $kind }
subagents-canonical-reading = Canonical child conversation · { $count } ancestry entries · { $number } live projections
subagents-live-reading = Typed live-only conversation · no canonical history · { $number } live projections
subagents-refreshing-reading = Showing the last adopted reading while this refresh awaits correlated evidence.
subagents-display-truncated = Display truncated at 16,384 characters; source evidence is larger.
subagents-empty-title = No subagents yet
subagents-empty-detail = Progress will appear here when collaboration starts.
subagents-no-data = No data available
subagents-progress = Task progress
subagents-no-steps = No reported steps.
subagents-observation = Diagnostics
subagents-protocol-unavailable = Unable to retrieve subagent status. Expand Diagnostics to view the error.
composer-attachment-add = Image or text file…
composer-attachment-sheet-title = Add attachments
composer-attachment-photos = Photo Library
composer-attachment-photos-hint = Select one or more photos from your library
composer-attachment-files = Choose Files
composer-attachment-files-hint = Import one or more images or UTF-8 text files
composer-attachment-close-preview = Close preview
composer-attachment-read-failed = Cannot inspect or read the file; choose it again.
composer-attachment-regular-file = Choose a regular file, not a folder, link or device.
composer-attachment-file-limit = Attachment exceeds the 4 MiB import limit; choose a smaller file or image.
composer-attachment-clipboard-encoding = Clipboard image encoding is invalid or unsupported; copy the image again.
composer-attachment-clipboard-unsupported = Clipboard content is not a supported PNG, JPEG, GIF or WebP image.
composer-attachment-image-decode-failed = Cannot decode the image: { $reason }. Remove this item and add a supported image again.
composer-attachment-binary-unsupported = Binary/PDF files are not supported; choose an image or export UTF-8 text.
composer-attachment-text-encoding = File is not UTF-8 text; export UTF-8 text or choose an image.
composer-attachment-reader-stopped = Attachment reader stopped; remove this item and add it again.
composer-attachment-input-refused = Input refused: { $reason }; remove this item or choose smaller supported content.
composer-attachment-capabilities-unknown = Image capabilities are not yet known; connect the session and add the image again.
composer-attachment-draft-limit = Attachments exceed the 8 MiB draft limit; remove an item and add it again.
session-queue-pending = Waiting for the original queue receipt…
session-queue-applied = Queue action acknowledged. Returned work waits for local save with your existing draft; send explicitly when ready.
session-queue-unknown = Queue outcome unknown: { $reason }. No replay; the original receipt is retained.
session-queue-malformed = Invalid queue receipt. No replay or draft import.
session-queue-refused = Queue action refused: { $reason }. No automatic replay.
session-reading-loading = Loading messages…
session-user-message-expand = Show more
session-user-message-collapse = Show less
session-history-loading = Loading earlier messages…
session-history-failed = Could not load earlier messages. Retry
session-history-load-earlier = Load earlier messages
workspace-draft-thinking = Thinking
workspace-draft-agent = Agent
workspace-draft-model = Model
session-list-close = Close sessions
session-runtime-idle = idle
session-runtime-starting = starting
session-runtime-ready = ready
session-runtime-running = running
session-runtime-waiting = waiting
session-runtime-retrying = retrying
session-runtime-compacting = compacting
session-runtime-stopping = stopping
session-runtime-crashed = crashed
session-phase-queued = queued
session-phase-streaming = streaming
session-phase-retrying = retrying
session-phase-compacting = compacting
session-phase-waiting = waiting for input
session-phase-failed = failed
session-phase-aborted = aborted
session-activity-queued = queued
session-activity-running = running
session-activity-waiting = waiting
session-activity-done = done
session-activity-failed = failed
session-activity-cancelled = cancelled
session-activity-interrupted = interrupted
session-kind-tool = Tool
session-role-system = System
session-role-user = You
session-role-assistant = Pi
session-role-tool-result = Tool result
session-role-bash = Bash
session-role-branch-summary = Branch summary
session-role-compaction-summary = Compaction summary
session-notification-info = Info
session-notification-warning = Warning
session-notification-error = Error
session-compaction-running = Compacting context
session-compaction-title = Context compaction
session-working = Working
session-worked-for = Worked for { $duration }
session-thinking = Thinking
session-input = Input
session-output = Output
session-payload-code = Code
session-copy-code = Copy code
session-operations-count = { $count ->
    [one] { $count } operation
   *[other] { $count } operations
}
session-image-unknown-type = Image (unknown type)
session-attachment-stack = Browse { $count } attachments
session-message-error = error
session-actions-reads = { $count ->
    [one] Read 1 file
   *[other] Read { $count } files
}
session-actions-edits = { $count ->
    [one] Edited 1 file
   *[other] Edited { $count } files
}
session-actions-writes = { $count ->
    [one] Wrote 1 file
   *[other] Wrote { $count } files
}
session-actions-searches = { $count ->
    [one] Searched once
   *[other] Searched { $count } times
}
session-actions-commands = { $count ->
    [one] Ran 1 command
   *[other] Ran { $count } commands
}
session-actions-agents = { $count ->
    [one] Called 1 agent
   *[other] Called { $count } agents
}
session-actions-thoughts = { $count ->
    [one] Reasoned once
   *[other] Reasoned { $count } times
}
session-actions-reviews = { $count ->
    [one] Reviewed 1 action
   *[other] Reviewed { $count } actions
}
session-actions-working = Working
session-actions-records = { $count ->
    [one] Used 1 other tool
   *[other] Used { $count } other tools
}
session-actions-separator = { ", " }
session-actions-more = { $summary }, and { $other }
session-actions-other-operations = { $count ->
    [one] Performed 1 other action
   *[other] Performed { $count } other actions
}
session-notification-unknown = Notification ({ $level })
session-diagnostic = Diagnostic
session-raw-record = Raw record
session-hook = Hook
session-hook-running = Running
session-hook-observed-running = Last observed running
session-hook-completed = Completed
session-hook-failed = Failed
session-hook-blocked = Blocked
session-hook-stopped = Stopped
session-hook-retention = { $count } hook observations omitted by retention limits
subagents-copy = Copy source
session-copy-reply = Copy reply
session-supervisor-decision = Subagent decision request
session-supervisor-interview = Subagent interview request
session-supervisor-progress = Subagent progress update
session-supervisor-reply-requested = Reply requested
session-supervisor-request-body = Request body
session-supervisor-original-message = Original message
session-supervisor-details = Original details (JSON)
session-notice-attention = Attention required
session-notice-long-running = Long-running notice
session-notice-result = Result notice
session-notice-delivery-failed = Delivery failed
session-notice-delivery-partial = Partially delivered
session-notice-delivery-recovered = Delivery recovered
session-notice-more = +{ $count } more
session-notice-outcome-completed = completed
session-notice-outcome-failed = failed
session-notice-outcome-paused = paused
session-notice-outcome-stopped = stopped
session-activity-detail-parameters = Parameters
session-activity-detail-raw = Raw
session-activity-detail-formatted = Fields
session-activity-detail-empty = No additional details
session-code-show-all = Show all ({ $lines } lines)
session-code-collapse = Collapse
session-copy-text = Copy
session-copied = Copied
subagents-pill-title = Subagents
subagents-pill-a11y = { $total } subagents, { $running } running
subagents-pill-omitted = +{ $count } omitted
subagents-archive = Archive
subagents-archive-item = Archive { $name }
subagents-archive-all = Archive all
subagents-archived-summary = { $count } archived
subagents-restore-archived = Restore
subagents-open-panel = Open { $name }
subagents-parent-session = Parent
subagents-steer-placeholder = Send guidance to this subagent…
subagents-steer-send = Send guidance
subagents-steer-sending = Sending…
subagents-steer-queued = Queued for subagent
subagents-steer-delivered = Delivered
subagents-steer-refused = Refused: { $reason }
subagents-steer-refused-generic = Guidance refused
subagents-steer-unknown = Delivery status unknown
subagents-steer-check-status = Check status
subagents-steer-limit-exceeded = Message exceeds 8 KB limit
subagents-steer-waiting-live = Waiting for live subagent connection…
subagents-steer-paused-hint = Connection lost; draft saved locally
subagents-panel-fallback-title = Subagent
subagents-reading-empty = No child conversation messages yet.
subagents-reading-unavailable = Child conversation reading is unavailable.
subagents-reading-gap-uncaptured = Canonical child conversation unavailable: only a plugin status preview was returned.
subagents-reading-gap-history-absent = Canonical child conversation unavailable: no history or live stream was returned.
subagents-reading-gap-ancestry-rejected = Canonical child conversation unavailable: history has no usable active ancestry ({ $error }).
subagents-evidence-capture-producer = Bounded capture evidence (not the full conversation)
subagents-evidence-plugin-producer = Plugin preview only (not part of the child conversation)
session-system-notice-completed-title = Session completed
session-system-notice-completed-session-title = { $session } · Completed
session-system-notice-completed-workspace-title = { $workspace } · Completed
session-system-notice-completed-body = { $session } · { $workspace }
session-system-notice-completed-workspace-body = Finished in { $workspace }
session-system-notice-failed-title = Session failed
session-system-notice-failed-body = { $session } · { $workspace }
session-system-notice-failed-workspace-body = Task failed in { $workspace }
session-system-notice-crashed-title = Session interrupted
session-system-notice-crashed-body = { $session } · { $workspace }
session-system-notice-crashed-workspace-body = Session crashed in { $workspace }
session-system-notice-approval-title = Approval needed
session-system-notice-approval-body = { $session } · { $workspace }
session-system-notice-approval-workspace-body = Waiting for approval in { $workspace }
session-system-notice-input-title = Input needed
session-system-notice-input-body = { $session } · { $workspace }
session-system-notice-input-workspace-body = Waiting for input in { $workspace }
