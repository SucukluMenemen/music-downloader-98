const test = require("node:test");
const assert = require("node:assert/strict");
const PlayQueue = require("../app/ui/play-queue.js");

test("shuffle preserves current slot, supports duplicates and returns to original order", () => {
  const q = new PlayQueue();
  q.start(["a","b","a","c","d","e"],2,false);
  q.toggle();
  assert.equal(q.order[q.index],2);
  assert.deepEqual(q.sequence.slice(0,3),["a","b","a"]);
  assert.deepEqual(q.sequence.slice(3).sort(),["c","d","e"]);
  q.toggle();
  assert.equal(q.index,2);
  assert.deepEqual(q.sequence,["a","b","a","c","d","e"]);
  q.start(["a","b","c"],1,true);
  assert.equal(q.current,"b");
  assert.equal(q.index,0);
});

test("insertion, moving upcoming tracks, clearing and removal preserve the active song", () => {
  for (const shuffle of [true,false]) {
    const q = new PlayQueue();
    q.start(["a","b","c"],0,shuffle);
    q.insert(["d","a"],true);
    q.insert(["e"]);
    assert.deepEqual(q.sequence.slice(0,3),["a","d","a"]);
    assert.equal(q.sequence.at(-1),"e");
    q.move(1,1);
    q.remove(1);
    assert.deepEqual(q.sequence.slice(0,2),["a","d"]);
    q.move(1,-1);
    q.remove(0);
    assert.equal(q.current,"a");
    q.advance(1);
    q.clearUpcoming();
    assert.equal(q.current,"d");
    assert.deepEqual(q.sequence,["a","d"]);
  }
});

test("repeat one applies to automatic transitions, repeat all wraps in either direction", () => {
  const q = new PlayQueue();
  q.start(["a","b"],0,false);
  assert.equal(q.advance(-1),false);
  q.repeat = "one";
  assert.ok(q.advance(1,true));
  assert.equal(q.current,"a");
  q.advance(1);
  assert.equal(q.current,"b");
  q.repeat = "off";
  assert.equal(q.advance(1,true),false);
  q.repeat = "all";
  assert.ok(q.advance(1,true));
  assert.equal(q.current,"a");
  assert.ok(q.advance(-1));
  assert.equal(q.current,"b");
});

test("restart drops unavailable files, preserves history, order and the correct duplicate", () => {
  const q = new PlayQueue();
  const saved = {queue:["a","b","c","b"],order:[1,0,3,2],index:2,repeat:"all",shuffle:true};
  assert.ok(q.restore(saved,new Set(["b","c"])));
  assert.deepEqual(q.sequence,["b","b","c"]);
  assert.equal(q.index,1);
  assert.equal(q.repeat,"all");
  assert.ok(q.shuffle);
  assert.ok(!q.restore(saved,new Set(["a","c"])));
  assert.equal(q.current,"a");
  assert.ok(!q.restore(saved,new Set()));
  assert.equal(q.index,-1);
});
