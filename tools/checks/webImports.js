'use strict';

// Pack modules share the server's /web/ imports. Resolve them to the same
// sources in Node, including transitive imports from the converter models.
const { registerHooks } = require('node:module');
const { pathToFileURL } = require('node:url');
const path = require('node:path');
const root = pathToFileURL(path.resolve(__dirname, '../..') + path.sep);
registerHooks({
  resolve(specifier, context, next) {
    return next(specifier.startsWith('/web/') ? new URL(specifier.slice(1), root).href : specifier, context);
  }
});
