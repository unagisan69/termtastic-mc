'use strict';
const commonEmoji = [
 ['👋','wave hello goodbye'],['🙂','smile happy'],['😊','smile blush happy'],['😄','grin smile'],['😂','laugh tears joy'],['🤣','laugh rolling'],['😢','cry sad'],['😭','cry sob'],['😅','sweat smile'],['😉','wink'],['😎','cool sunglasses'],['🤔','think question'],['😮','surprise wow'],['😴','sleep tired'],['😬','grimace'],['🥳','party celebrate'],
 ['👍','thumbs up yes okay'],['👎','thumbs down no'],['👌','okay'],['✌️','peace'],['🤞','fingers crossed luck'],['🙏','thanks please'],['💪','strong strength'],['🤝','handshake agree'],['❤️','heart love'],['💚','green heart'],['🎉','celebrate party'],['✅','check done yes'],['❌','cross no'],['⚠️','warning caution'],['🆘','help emergency sos'],['❓','question'],
 ['📻','radio mesh'],['📡','antenna signal'],['🔋','battery power'],['🪫','battery low'],['🔌','power charging'],['📍','location pin'],['🗺️','map'],['🧭','compass direction'],['🏠','home base'],['⛺','camp tent'],['🥾','hike boots'],['🚶','walk'],['🚗','car travel'],['🚲','bike'],['🏔️','mountain'],['🌲','forest tree'],['☀️','sun clear'],['🌧️','rain weather'],['⛈️','storm lightning'],['❄️','snow cold'],['🔥','fire hot'],['💧','water'],['☕','coffee'],['🍎','apple food']
];
let emojiSelection=[0,0];
function closeEmoji() { $('emoji-picker').hidden=true; $('emoji-toggle').setAttribute('aria-expanded','false'); }
function renderEmoji() {
 const query=$('emoji-search').value.trim().toLowerCase();
 const matches=commonEmoji.filter(([glyph,name])=>!query || name.includes(query) || glyph===query);
 $('emoji-grid').replaceChildren(...matches.map(([glyph,name])=>{
  const button=element('button','emoji-choice',glyph);button.type='button';button.title=name;button.setAttribute('aria-label',name);
  button.onclick=()=>{
   const input=$('text'),[start,end]=emojiSelection;
   input.setRangeText(glyph,start,end,'end');drafts[selected]=input.value;drawCount();closeEmoji();input.focus();
  };return button;
 }));
 if(!matches.length)$('emoji-grid').append(element('p','empty','No matching emoji'));
}
$('emoji-toggle').onclick=()=>{
 if(!$('emoji-picker').hidden){closeEmoji();return;}
 const input=$('text');emojiSelection=[input.selectionStart,input.selectionEnd];
 $('emoji-search').value='';renderEmoji();$('emoji-picker').hidden=false;$('emoji-toggle').setAttribute('aria-expanded','true');$('emoji-search').focus();
};
$('emoji-search').oninput=renderEmoji;
$('emoji-close').onclick=()=>{closeEmoji();$('text').focus();};
$('emoji-picker').addEventListener('keydown',event=>{if(event.key==='Escape'){event.preventDefault();closeEmoji();$('text').focus();}});
