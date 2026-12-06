import {createHash, randomBytes} from 'node:crypto';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import {spawn} from 'node:child_process';
import {setTimeout as delay} from 'node:timers/promises';

export async function ensureService(home,env,native=false) {
  const desired=env.ALMUX_UPSTREAM || env.ANTHROPIC_BASE_URL;
  let previousUrl;
  async function probe() {
    let info;
    try { info=JSON.parse(readFileSync(join(home,'serve.json'),'utf8')); }
    catch(error) { if(error.code==='ENOENT')return false; throw error; }
    if(!Number.isInteger(info.port) || info.port<1 || info.port>65535 || typeof info.key!=='string') throw new Error('Invalid almux serve.json');
    const url='http://127.0.0.1:'+info.port;
    previousUrl=url;
    const challenge=randomBytes(32).toString('hex');
    let response;
    try { response=await fetch(url+'/api/startup',{headers:{'x-almux-challenge':challenge},redirect:'error',signal:AbortSignal.timeout(2500)}); }
    catch(error) { if(error.cause?.code==='ECONNREFUSED')return false; throw error; }
    if(!response.ok)throw new Error('Running almux does not support profile startup. Restart it with this branch’s binary.');
    const {proof,upstreamHash}=await response.json();
    const digest=value=>createHash('sha256').update(value.replace(/\/+$/,'')).digest('hex');
    if(proof!==createHash('sha256').update('almux-startup-v1/'+challenge+'/'+info.key).digest('hex')) throw new Error('Unable to verify the running almux service');
    if(native && upstreamHash!==digest('https://api.anthropic.com'))throw new Error('Native HTTPS requires the direct Anthropic endpoint');
    if(desired && desired.replace(/\/+$/,'')!==url && digest(desired)!==upstreamHash) throw new Error('Running almux uses a different upstream');
    return info.port;
  }
  const current=await probe();
  if(current)return current;
  if(desired && desired.replace(/\/+$/,'')===previousUrl)throw new Error('The parent almux service stopped. Restart it before resuming this session.');
  if(native && desired && desired.replace(/\/+$/,'')!=='https://api.anthropic.com')throw new Error('Native HTTPS requires the direct Anthropic endpoint');
  if(!env.ALMUX_EXECUTABLE)throw new Error('Start almux serve or use almux run');
  const child=spawn(env.ALMUX_EXECUTABLE,['serve'],{env:{...env,...(desired?{ALMUX_UPSTREAM:desired}:{})},detached:true,windowsHide:true,stdio:'ignore'});
  let failure;
  child.on('error',error=>{failure=error;});
  child.unref();
  for(let attempt=0;attempt<60;attempt++) {
    await delay(100);
    const port=await probe();
    if(port)return port;
    if(failure)break;
  }
  throw new Error('Could not start almux. Run almux serve to see its configuration or port error.');
}
