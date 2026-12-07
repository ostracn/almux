import { readFileSync } from 'node:fs';

const gitDenied=new Set(['push','merge','reset','rebase']);
const ghVerbs=new Set(['comment','review','merge','edit','close','reopen','create','delete','ready']);
const withValue={git:new Set(['-C','-c','--git-dir','--work-tree','--namespace','--exec-path','--config-env']),gh:new Set(['-R','--repo','--hostname'])};
const wrappers=new Set(['rtk','env','command','sudo','exec','nice','time','nohup','xargs']);
const shells=new Set(['sh','bash','zsh','dash','pwsh','powershell','cmd']);

function words(text) {
  const out=[];
  let word='',open=null,any=false;
  for(const ch of text) {
    if(open){if(ch===open)open=null;else word+=ch;}
    else if(ch==='"'||ch==="'"){open=ch;any=true;}
    else if(/\s/.test(ch)||';|&()`'.includes(ch)){if(word||any)out.push(word);word='';any=false;if(ch!==' '&&ch!=='\t')out.push(null);}
    else word+=ch;
  }
  if(word||any)out.push(word);
  return out;
}

function denied(command,depth=0) {
  if(depth>3)return true;
  const segments=[[]];
  for(const w of words(command)){if(w===null)segments.push([]);else segments.at(-1).push(w);}
  return segments.some(seg=>{
    let i=0;
    while(i<seg.length&&(/^\w+=/.test(seg[i])||wrappers.has(base(seg[i]))))i++;
    if(i>=seg.length)return false;
    const prog=base(seg[i]);
    const rest=seg.slice(i+1);
    if(shells.has(prog)){
      const at=rest.findIndex(a=>/^[-/]+(c|command)$/i.test(a));
      return at>=0&&denied(rest.slice(at+1).join(' '),depth+1);
    }
    if(prog!=='git'&&prog!=='gh')return false;
    const args=[];
    for(let j=0;j<rest.length;j++){
      if(!args.length&&rest[j].startsWith('-')){if(withValue[prog].has(rest[j]))j++;continue;}
      args.push(rest[j]);
    }
    if(prog==='git')return gitDenied.has(args[0]);
    if(args[0]==='api')return true;
    return ['pr','issue'].includes(args[0])&&ghVerbs.has(args[1]);
  });
}

function base(word) {
  return word.replace(/\\/g,'/').split('/').pop().replace(/\.exe$/i,'').toLowerCase();
}

let input;
try{input=JSON.parse(readFileSync(0,'utf8'));}catch{process.exit(0);}
const command=input?.tool_input?.command;
if(input?.tool_name==='Bash'&&typeof command==='string'&&denied(command)){
  process.stderr.write('The inspector reads and runs checks only: it must not push, merge, reset, rebase, comment or review.\n');
  process.exit(2);
}
