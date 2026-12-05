const {test}=require('node:test'),assert=require('node:assert/strict');
const {addShortcut,decode,encode,crc32,gameId}=require('./steam');
test('CRC32 matches its published check vector',()=>assert.equal(crc32('123456789'),0xcbf43926));
test('new shortcut round-trips and registering again is idempotent',()=>{
  const first=addShortcut(null,'P:\\Orla App\\OrlaLauncher.exe');assert.equal(first.changed,true);
  assert.deepEqual(encode(decode(first.buffer)),first.buffer);
  const second=addShortcut(first.buffer,'P:\\Orla App\\OrlaLauncher.exe');assert.equal(second.changed,false);assert.deepEqual(second.buffer,first.buffer);
  assert.equal(second.appid,first.appid);assert.equal(BigInt(gameId(first.appid))&0xffffffffn,0x02000000n);
});
test('existing unrelated shortcuts retain every byte and all tags',()=>{
  const original=addShortcut(null,'D:\\Other App\\OrlaLauncher.exe');
  const before=decode(original.buffer)[0].value[0].raw;
  const added=addShortcut(original.buffer,'P:\\Orla App\\OrlaLauncher.exe');
  const shortcuts=decode(added.buffer)[0].value;assert.equal(shortcuts.length,2);assert.deepEqual(shortcuts[0].raw,before);
});
test('malformed binary and command-like executable paths are refused',()=>{
  assert.throws(()=>addShortcut(Buffer.from([0,115,0,0]),'P:\\Orla.exe'));
  assert.throws(()=>addShortcut(null,'"P:\\Orla.exe" --extra'));
  assert.throws(()=>addShortcut(null,'relative.exe'));
});
