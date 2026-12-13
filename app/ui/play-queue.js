// Queue positions are distinct from track IDs. The same song can occur twice in an M3U.
class PlayQueue {
  constructor() {
    this.queue = [];
    this.order = [];
    this.index = -1;
    this.shuffle = false;
    this.repeat = "off";
  }

  get current() { return this.queue[this.order[this.index]]; }
  get sequence() { return this.order.map(n => this.queue[n]); }

  static shuffled(array) {
    for (let i = array.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [array[i], array[j]] = [array[j], array[i]];
    }
    return array;
  }

  start(ids, index, shuffle) {
    this.queue = [...ids];
    this.shuffle = !!shuffle;
    this.order = ids.map((_, n) => n);
    if (this.shuffle) {
      if (index == null) PlayQueue.shuffled(this.order);
      else this.order = [index, ...PlayQueue.shuffled(this.order.filter(n => n !== index))];
    }
    this.index = !ids.length ? -1 : (this.shuffle ? 0 : (index ?? 0));
  }

  toggle() {
    if (!this.queue.length) { this.shuffle = !this.shuffle; return; }
    const current = this.order[this.index];
    if (this.shuffle) this.start(this.queue, current, false);
    else {
      this.order = [...this.order.slice(0, this.index + 1), ...PlayQueue.shuffled(this.order.slice(this.index + 1))];
      this.shuffle = true;
    }
  }

  advance(direction, automatic = false) {
    if (!this.current) return false;
    if (automatic && this.repeat === "one") return true;
    const target = this.index + direction;
    if (target >= 0 && target < this.queue.length) { this.index = target; return true; }
    if (this.repeat !== "all") return false;
    this.index = direction > 0 ? 0 : this.queue.length - 1;
    return true;
  }

  insert(ids, next = false) {
    if (!ids.length) return;
    if (!this.current) { this.start(ids, 0, this.shuffle); return; }
    const newIndexes = ids.map((_, i) => this.queue.length + i);
    this.queue.push(...ids);
    this.order.splice(next ? this.index + 1 : this.order.length, 0, ...newIndexes);
    if (!this.shuffle) this.start(this.sequence, this.index, false);
  }

  move(index, delta) {
    const target = index + delta;
    if (index <= this.index || target <= this.index || target >= this.order.length) return;
    [this.order[index], this.order[target]] = [this.order[target], this.order[index]];
    if (!this.shuffle) this.start(this.sequence, this.index, false);
  }

  remove(index) {
    if (index <= this.index || index >= this.order.length) return;
    const [slot] = this.order.splice(index, 1);
    this.queue.splice(slot, 1);
    this.order = this.order.map(n => n > slot ? n - 1 : n);
  }

  clearUpcoming() {
    this.start(this.sequence.slice(0, this.index + 1), this.index, false);
  }

  restore(session, tracks) {
    if (!Array.isArray(session.queue) || !Array.isArray(session.order)) return false;
    const remap = new Map(), kept = [];
    session.queue.forEach((id, i) => {
      if (tracks.has(id)) { remap.set(i, kept.length); kept.push(id); }
    });
    this.queue = kept;
    this.order = session.order.filter(n => remap.has(n)).map(n => remap.get(n));
    this.index = this.order.indexOf(remap.get(session.order[session.index]));
    const retained = this.index !== -1;
    if (!retained && kept.length) this.index = 0;
    this.shuffle = !!session.shuffle;
    this.repeat = session.repeat || "off";
    return retained;
  }
}
if (typeof module !== "undefined") module.exports = PlayQueue;
