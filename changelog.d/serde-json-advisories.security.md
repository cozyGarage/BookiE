Updated the JSON parser to close two advisories: crafted JSON could exhaust the stack past the nesting limit, or carry an embedded raw JSON value that was not validated.
