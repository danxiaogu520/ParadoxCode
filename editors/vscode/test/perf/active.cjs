// Read the activated extension's modules. Loading a second client would
// disconnect the probe from the session we want to measure. Frozen builds
// may still use the older flat output layout.
const path = require('node:path');

exports.activeModule = function (extension, ...names) {
    for (const name of names) {
        const file = path.join(extension.extensionPath, 'out', name + '.js');
        // VS Code and the launcher can disagree on the case of a Windows drive letter.
        const loaded = Object.keys(require.cache).find(key => path.relative(key, file) === '');
        if (loaded) return require.cache[loaded].exports;
    }
    throw new Error('Extension did not load any of: ' + names.join(', '));
};
