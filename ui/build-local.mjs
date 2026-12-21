// Build with the already installed sibling UI dependencies; no installs or edits there.
import {createRequire} from 'node:module';
import {fileURLToPath,pathToFileURL} from 'node:url';
import {resolve,dirname} from 'node:path';
import {existsSync} from 'node:fs';
const root=dirname(fileURLToPath(import.meta.url));
const deps=existsSync(resolve(root,'node_modules/vite'))?root:resolve(root,'../../08-批量水印工具/ui');
const require=createRequire(resolve(deps,'package.json'));
const {build}=await import(pathToFileURL(require.resolve('vite')).href);
const names=['react-dom/client','react-dom','react/jsx-runtime','react','lucide-react','@astryxdesign/core/Button','@astryxdesign/core/CheckboxInput','@astryxdesign/core/Slider','@astryxdesign/core/TextInput','@astryxdesign/core/theme','@astryxdesign/core/reset.css','@astryxdesign/core/astryx.css','@astryxdesign/theme-neutral/built','@astryxdesign/theme-neutral/theme.css'];
await build({root,configFile:false,base:'./',resolve:{alias:names.map(name=>({find:new RegExp('^'+name.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')+'$'),replacement:require.resolve(name)}))},build:{outDir:resolve(root,'../source/ui_dist'),emptyOutDir:true,rollupOptions:{onwarn(warning,handler){if(warning.code==='MODULE_LEVEL_DIRECTIVE'&&warning.message.includes('use client'))return;handler(warning);}}}});
