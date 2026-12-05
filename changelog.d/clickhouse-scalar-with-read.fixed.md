ClickHouse queries that start with a scalar WITH (WITH <expression> AS <name> SELECT ...) are recognised as reads, so they no longer ask for approval or get refused on read-only connections.
