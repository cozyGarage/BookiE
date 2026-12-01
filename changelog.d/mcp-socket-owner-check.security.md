The MCP socket now re-checks its directory after creating it and trusts the current user as the owner, closing a narrow race when XDG_RUNTIME_DIR is unset.
