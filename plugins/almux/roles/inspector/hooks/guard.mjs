import { readFileSync } from 'node:fs';

const gitOk=new Set(['log','show','diff','status','rev-parse','rev-list','ls-files','ls-tree','cat-file','blame','merge-base','describe','grep','shortlog','name-rev','for-each-ref','diff-tree','show-ref','add','commit']);
const branchOk=new Set(['-a','-r','--list','--show-current','--contains']);
const ghOk=new Set(['pr view','pr diff','pr checks','pr list','pr status','run list','run view','issue view','issue list','repo view','release list','release view','auth status']);
const gitValue=new Set(['-C','--git-dir','--work-tree','--namespace']);
const ghValue=new Set(['-R','--repo','--hostname']);
const wrappers=new Set(['rtk','env','command','sudo','exec','nice','time','nohup','timeout']);
const wrapperValue={env:new Set(['-u','-C','-S','--unset','--chdir','--split-string']),nice:new Set(['-n','--adjustment']),sudo:new Set(['-u','-g','-h','-p','-C','-D','-R','-T','-U'])};
const refused=new Set(['sh','bash','zsh','dash','ksh','fish','csh','tcsh','pwsh','powershell','cmd','eval','source','.','xargs']);
const unreadable=/\$\(|`|<<|<\(|>\(/;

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

function gitDenied(rest) {
  let i=0;
  while(i<rest.length&&rest[i].startsWith('-')){
    const o=rest[i].split('=')[0];
    if(o==='-c'||o==='--config-env'||o==='--exec-path'||o==='--super-prefix')return true;
    i+=gitValue.has(rest[i])?2:1;
  }
  const sub=rest[i];
  const args=rest.slice(i+1);
  if(!gitOk.has(sub)&&!['branch','remote','config','worktree'].includes(sub))return true;
  if(sub==='branch')return args.some(a=>!branchOk.has(a));
  if(sub==='remote')return !(args[0]==='-v'||args[0]==='show');
  if(sub==='config')return args[0]!=='--get';
  if(sub==='worktree')return args[0]!=='list';
  return false;
}

function ghDenied(rest) {
  const verbs=[];
  for(let i=0;i<rest.length&&verbs.length<2;i++){
    if(rest[i].startsWith('-')){if(ghValue.has(rest[i]))i++;continue;}
    verbs.push(rest[i]);
  }
  return !ghOk.has(verbs.join(' '));
}

function denied(command) {
  if(unreadable.test(command))return true;
  const segments=[[]];
  for(const w of words(command)){if(w===null)segments.push([]);else segments.at(-1).push(w);}
  return segments.some(seg=>{
    let i=0;
    while(i<seg.length){
      const name=base(seg[i]);
      if(/^\w+=/.test(seg[i])){i++;continue;}
      if(!wrappers.has(name))break;
      i++;
      if(name==='rtk'&&['bypass','proxy'].includes(seg[i]))i++;
      while(i<seg.length&&seg[i].startsWith('-'))i+=wrapperValue[name]?.has(seg[i])?2:1;
      if(name==='timeout')i++;
    }
    if(i>=seg.length)return false;
    const prog=base(seg[i]);
    const rest=seg.slice(i+1);
    if(refused.has(prog))return true;
    if(prog==='git')return gitDenied(rest);
    if(prog==='gh')return ghDenied(rest);
    return false;
  });
}

function base(word) {
  return word.replace(/\\/g,'/').split('/').pop().replace(/\.exe$/i,'').toLowerCase();
}

let input;
try{input=JSON.parse(readFileSync(0,'utf8'));}catch{process.exit(0);}
const command=input?.tool_input?.command;
if(input?.tool_name==='Bash'&&typeof command==='string'&&denied(command)){
  process.stderr.write('The inspector reads and runs checks only: it runs read-only git and gh commands and refuses anything it cannot read.\n');
  process.exit(2);
}
