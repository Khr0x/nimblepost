---
"@nimblepost/desktop": patch
---

Add Scripts, Tests, and Settings to the request editor, with inherited sources and an overflow menu for narrow windows. Load text files from Body and open History from the Response header. The Scripts tab groups hooks in a resizable list next to a JavaScript editor with syntax highlighting. Adjust the width and height with draggable dividers. Send runs request and inherited hooks automatically. Number assertions to match their results and show those results when sending from Tests. Request settings display inherited HTTP values and hide the redirect limit while redirects are off.

Configure a request variable's type, required state, visibility, and description from its row. Sensitive values are masked in the editor and request preview, while the request file retains the value.

Configure Required, Sensitive, and Description from each request header's row. Required headers must resolve to a nonblank value before sending.

Configure Required, Sensitive, and Description on query params. Sensitive rows are hidden from the editable URL and can be opened from the lock icon.

Manage header and variable options in collection and folder settings. Inherited options validate and mask the values used by the request.
