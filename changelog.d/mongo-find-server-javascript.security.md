A MongoDB find whose filter uses $where, $function or $accumulator (server-side JavaScript) is no longer treated as a plain read, so it no longer skips write review.
