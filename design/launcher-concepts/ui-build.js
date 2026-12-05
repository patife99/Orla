'use strict';
const fs=require('node:fs'),path=require('node:path'),crypto=require('node:crypto');
const hash=crypto.createHash('sha256');
hash.update(require('./package.json').version);
for(const file of ['index.html','style.css','gta-direction.css','launcher.css','components.css','app.js','tweaks.js','components.js','i18n.js','gamepad.js','community-ui.js','community-client.js','community-link.js','updater-ui.js','update-config.json'])hash.update(file).update(fs.readFileSync(path.join(__dirname,file)));
module.exports={version:require('./package.json').version,uiBuild:hash.digest('hex')};
