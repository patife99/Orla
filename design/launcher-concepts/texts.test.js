'use strict';
const test=require('node:test'),assert=require('node:assert/strict');
globalThis.window={};require('./i18n');const text=window.ORLA_TEXT;
test('the launch notices and help texts exist in both languages in plain text',()=>{
  for(const key of ['closeRadeonHelp','radeonRefused','reuseTextureMipsHelp','hotOn','commit_restart','commit_enlarge','commit_busy','commit_free_disk']){
    const value=text[key];
    assert.ok(Array.isArray(value)&&value.length===2,key);
    for(const part of value){
      assert.equal(typeof part,'string',key);assert.ok(part.length>20,key);
      assert.ok(!part.includes('—'),key+' has an em dash');
      assert.ok(!/\p{Extended_Pictographic}/u.test(part),key+' has an emoji');
    }
  }
});
test('the notices carry the numbers and names they are given',()=>{
  for(const key of ['commit_restart','commit_enlarge','commit_busy','commit_free_disk'])for(const part of text[key]){assert.match(part,/\{free\} GB/);assert.match(part,/\{need\} GB/);}
  for(const part of text.radeonRefused)assert.ok(part.includes('{names}'));
});
test('the texture reuse help speaks of RAM and of the disk',()=>{
  assert.match(text.reuseTextureMipsHelp[0],/RAM/);assert.match(text.reuseTextureMipsHelp[0],/disco/);
  assert.match(text.reuseTextureMipsHelp[1],/RAM/);assert.match(text.reuseTextureMipsHelp[1],/disk/);
});
test('the draw distance help promises no gain it did not measure',()=>{
  for(const part of text.drawDistanceHelp)assert.doesNotMatch(part,/aliviar|lighten/);
});
test('the Portuguese texts keep their accents',()=>{
  assert.ok(text.commit_enlarge[0].includes('memória'));assert.ok(text.commit_enlarge[0].includes('paginação'));
  assert.ok(text.commit_busy[0].includes('memória'));assert.ok(text.commit_busy[0].includes('paginação'));assert.ok(text.commit_busy[0].includes('já'));
  assert.ok(text.hotOn[0].includes('medição'));assert.ok(text.radeonRefused[0].includes('não'));
});
