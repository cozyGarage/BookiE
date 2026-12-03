A connection URL whose password contains an unescaped /, ? or @ is now refused with a hint to percent-encode it, instead of moving part of the password into the host, database or connection name.
