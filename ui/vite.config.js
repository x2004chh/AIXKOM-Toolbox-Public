import {defineConfig} from 'vite';
export default defineConfig({base:'./',build:{outDir:'../source/ui_dist',emptyOutDir:true,rollupOptions:{onwarn(warn,handler){if(warn.code==='MODULE_LEVEL_DIRECTIVE' && warn.message.includes('use client'))return;handler(warn);}}}});
