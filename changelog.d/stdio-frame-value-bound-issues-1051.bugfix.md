Fixed a stdio MCP frame holding more JSON values than an HTTP request body may hold: the frame is now refused as an invalid request before it is parsed, instead of building a large value tree.
