#!/usr/bin/env python3
"""Adapt the pinned wasm-bindgen ABI to JSPI, retaining legacy sync callbacks."""
import re
import sys
from pathlib import Path
p=Path(sys.argv[1]);s=p.read_text()
if '// Revaro JSPI boundary' in s: raise SystemExit('Already adapted')
adapters=re.findall(r'function (__wasm_bindgen_func_elem_\w+)\(([^)]*)\) \{\n(.*?)\n\}',s,re.S)
if len(adapters)!=16: raise SystemExit('Callback ABI changed; review before adapting')
code=[]
for name,args,body in adapters:
    if len(re.findall(r'wasm\.__wasm_bindgen_func_elem_\w+\(',body))!=1: raise SystemExit('Unexpected callback')
    body=re.sub(r'wasm\.(__wasm_bindgen_func_elem_\w+)\(',r'await siglusPromising("\1")(',body)
    code.append(f'async function {name}_async({args}) {{\n{body}\n}}')
marker='    return {\n        __proto__: null,\n        "./game_launcher_bg.js": import0,\n    };'
if s.count(marker)!=1: raise SystemExit('Import ABI changed')
s=s.replace(marker,'''    if (globalThis.siglusAsyncVfs) {
        for (const name of Object.keys(import0)) if (name.startsWith('__wbg_siglusReadFile_')) {
            import0[name] = new WebAssembly.Suspending(async (ptr,len) => {
                const path = getStringFromWasm0(ptr,len);
                try { return addHeapObject(await globalThis.siglusReadFileAsync(path)); }
                catch (error) {globalThis.siglusAsyncFailure?.(error); throw error;}
            });
        }
    }
'''+marker)
for name in ['makeClosure','makeMutClosure']:
    marker=f'function {name}(arg0, arg1, dtor, f) {{'
    if s.count(marker)!=1: raise SystemExit('Closure ABI changed')
    s=s.replace(marker,marker+'\n    if (globalThis.siglusAsyncVfs) return makeSiglusAsyncClosure(arg0,arg1,dtor,siglusAsyncAdapters.get(f));')
s+='\n// Revaro JSPI boundary\n'+'\n'.join(code)+'\nconst siglusAsyncAdapters = new Map([\n'+',\n'.join(f'[{name},{name}_async]' for name,_,_ in adapters)+'''\n]);
const siglusPromisingExports = new Map();
function siglusPromising(name) {
    if (!siglusPromisingExports.has(name)) siglusPromisingExports.set(name, WebAssembly.promising(wasm[name]));
    return siglusPromisingExports.get(name);
}
// Do not re-enter the engine, its mutable closures or wasm-bindgen return
// areas while a stack is suspended. Hold every closure reference until its
// queued invocation completes, including callbacks delivered during a fetch.
let siglusCallbackTail = Promise.resolve();
function makeSiglusAsyncClosure(a,b,dtor,f) {
    if (!f) throw Error('Missing async callback adapter');
    const state={a,b,cnt:1,dtor};
    const real=(...args)=>{
        state.cnt++;
        const next=siglusCallbackTail.then(async()=>{
            try {return await f(state.a,state.b,...args);}
            finally {real._wbg_cb_unref();}
        });
        siglusCallbackTail=next.catch(error=>{
            console.error('[Siglus async boundary] callback failed',error);
            globalThis.siglusAsyncFailure?.(error);
        });
        return next;
    };
    real._wbg_cb_unref=()=>{
        if (--state.cnt===0) {
            state.dtor(state.a,state.b);state.a=0;CLOSURE_DTORS.unregister(state);
        }
    };
    CLOSURE_DTORS.register(real,state,state);
    return real;
}
'''
p.write_text(s)
