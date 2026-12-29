// Runs Play in CS2's resident script against a stand-in for HLAE, in Node.
// node preview_test.js <resident.js> <plays.json> paths|players|list
//
// Per frame, in the order of HLAE's source at d732556b: stage 5 (not while the
// demo is paused, research §27.5), the campath at curtime - offset
// (AfxHookSource2/main.cpp L676-706), then the script's view callback
// (L730-748). Console commands run after the frame.
//
// Arming happens right after a seek, and there demo time is already at the
// seek's target while curtime is still behind, so an offset set once is wrong.
// Measured in CS2 on 2026-12-29 (research §27.5): the path ran 1,591 to 1,592
// ticks ahead of demo time and stood on its last key, or 155 ahead after a Play
// in the middle of another. By the next frame drawn the clocks agreed. The
// faults here are made up: 320 ticks, ahead or behind (behind was never seen
// in CS2), and they last for 25 frames.
'use strict';
const fs = require('fs'), assert = require('assert');
const [, , script, playsFile, what] = process.argv;
const plays = JSON.parse(fs.readFileSync(playsFile, 'utf8'));

let now = 1e12;
Date.now = () => now;
const RATE = 64;
let FPS = 60;
let demo, tick = 0, paused = true, base = 40, fault = 0, faulty = 0, settle = 0;
const demoTime = () => tick / RATE;
const curTime = () => demoTime() + base + (faulty > 0 ? fault : 0);

// Frames a demo takes to load and a pause to take effect.
let loads = 0, lag = 0, beats = 0, lists = 0, listing = 0;
const later = [];
const acks = [], ran = [], views = [], shown = [], queue = [];
let touched = 0;
class Campath {
	#on = false; #hold = false; #offset = 0; #keys = [];
	get enabled() { return this.#on; }
	set enabled(v) { if (v) touched++; this.#on = v; }
	get hold() { return this.#hold; }
	set hold(v) { touched++; this.#hold = v; }
	get offset() { return this.#offset; }
	set offset(v) { touched++; assert(typeof v === 'number'); this.#offset = v; }
	load(file) {
		touched++;
		const xml = fs.readFileSync(file, 'utf8');
		this.#hold = /<campath[^>]* hold=/.test(xml);
		this.#offset = 0;
		this.#keys = [...xml.matchAll(/<p t="([^"]+)" x="([^"]+)"/g)].map((m) => [+m[1], +m[2]]);
		return this.#keys.length > 0;
	}
	save(file) {
		const m = /\\ack-(\d+)-(\w+)\.campath\.xml$/.exec(file);
		if (m) acks.push(m[1] + ' ' + m[2]);
		if (/\\beat\.campath\.xml$/.test(file)) beats++;
	}
	// What HLAE shows this frame: [campath time, x], or null for the game's
	// own view. Linear is enough to see where on the path it is.
	at(cur) {
		const k = this.#keys;
		if (!this.#on || k.length < 2) return null;
		let t = cur - this.#offset;
		const used = t, a = k[0][0], b = k[k.length - 1][0];
		if (this.#hold) t = t > b ? b : t < a ? a : t;
		if (!(a <= t && t <= b)) return null;
		let i = 1;
		while (i < k.length - 1 && t > k[i][0]) i++;
		const [t0, x0] = k[i - 1], [t1, x1] = k[i];
		return [used, x0 + (x1 - x0) * (t - t0) / (t1 - t0)];
	}
}
const main = new Campath();
globalThis.AdvancedfxCampath = Campath;
globalThis.AdvancedfxFs = { readDir: () => { lists++; now += listing; return { next() {} }; } };
const cvars = [];
globalThis.AdvancedfxCVar = class {
	constructor(i) { this.i = i; }
	static getIndexFromName(name) {
		if (!cvars.some((c) => c.name === name)) cvars.push({ name, value: 0 });
		return cvars.findIndex((c) => c.name === name);
	}
	get name() { return cvars[this.i] && cvars[this.i].name; }
	getType() { return 7; }
	get value() { return cvars[this.i].value; }
	set value(v) { ran.push(cvars[this.i].name + ' = ' + v); cvars[this.i].value = v; }
};

// Entity 1 is the shot's player, 2 the local one; 11 and 12 their pawns.
let mode = 4, target = -1;
const player = (pawn, id) => ({
	isPlayerController: () => true,
	isPlayerPawn: () => false,
	getSteamId: () => id,
	getPlayerPawnHandle: () => pawn,
});
const pawn = {
	isPlayerController: () => false,
	isPlayerPawn: () => true,
	getHealth: () => 100,
	getObserverMode: () => mode,
	getObserverTargetHandle: () => target,
	getRenderEyeOrigin: () => [tick, 2 * tick, 64],
	getRenderEyeAngles: () => [10, tick % 360, 0],
};
const entities = { 1: player(11, 76561197960265733n), 2: player(12, 5n), 11: pawn, 12: pawn };

const on = {};
const event = (name) => ({ on: (id, f) => { on[name] = f; }, off() {} });
globalThis.mirv = {
	events: {
		clientFrameStageNotify: event('stage'),
		cViewRenderSetupView: event('view'),
		removeEntity: event('remove'),
	},
	message(m) { assert(!/error/.test(m), m); },
	exec(c) { ran.push(c); queue.push(c); },
	getMainCampath: () => main,
	isPlayingDemo: () => demo !== undefined,
	isDemoPaused: () => paused,
	getDemoFilePath: () => demo,
	getDemoTick: () => (demo === undefined ? undefined : Math.floor(tick)),
	getDemoTime: () => (demo === undefined ? undefined : demoTime()),
	getCurTime: () => curTime(),
	getEntityFromIndex: (i) => entities[i] || null,
	getEntityFromSplitScreenPlayer: () => entities[2],
	isHandleValid: (h) => h > 0,
	getHandleEntryIndex: (h) => h,
};
// Frames until a seek is through (the demo goes on from its old place).
let seeks = 0, unseen = false, landed = 0;
function run(c) {
	const [name, arg] = c.replace(/"/g, '').split(/ (.*)/);
	if (name === 'playdemo') { demo = undefined; later.push([loads, () => { demo = arg; tick = 0; paused = false; }]); }
	if (name === 'demo_pause') later.push([lag, () => { paused = true; }]);
	if (name === 'demo_resume') paused = false;
	if (name === 'demo_gototick') {
		const land = () => {
			// Unseen: CS2 hung so long that it is past the old place again.
			tick = unseen ? tick + 1 : Number(arg);
			unseen = false;
			landed++;
			// The clocks jump, and are wrong for some frames.
			base += 7.5;
			faulty = settle;
		};
		if (seeks) later.push([seeks, land]); else land();
	}
	if (name === 'spec_mode') mode = Number(arg);
	if (name === 'spec_player') target = 11;
}
function frame() {
	now += 1000 / FPS;
	if (demo !== undefined && !paused) tick += RATE / FPS;
	if (faulty > 0) faulty--;
	const e = { curTime: curTime() };
	if (!paused) {
		on.stage({ curStage: 5, isBefore: true });
		on.stage({ curStage: 5, isBefore: false });
	}
	const got = main.at(e.curTime);
	shown.push({ tick, got });
	const v = on.view(e);
	if (v) views.push(v);
	for (const c of queue.splice(0)) run(c);
	for (const l of later.splice(0)) if (l[0]-- <= 0) l[1](); else later.push(l);
}

(0, eval)(fs.readFileSync(script, 'utf8'));
let n = 0;
function post(msg) {
	SightlinePreview.send({ n: ++n, msg: JSON.parse(JSON.stringify(msg)) });
	return n;
}
function send(name) {
	post(plays[name]);
	return plays[name];
}
function until(word, times = 1, of = n) {
	const mine = () => acks.filter((a) => a === of + ' ' + word).length;
	for (let i = 0; mine() < times; i++) {
		assert(i < 60 * FPS, 'no ' + word + ' for message ' + of + ': ' + acks.join(', '));
		frame();
	}
}

// From the first key to the last, the campath is where demo time is.
function check(play, name) {
	const seen = shown.filter((f) => f.tick >= play.start_tick && f.tick <= play.end_tick);
	assert(seen.length > 60, name + ': ' + seen.length + ' frames');
	const xs = [];
	for (const f of seen) {
		assert(f.got, name + ': HLAE shows the game\'s own view at tick ' + f.tick);
		const off = Math.abs(f.got[0] * RATE - f.tick);
		assert(off <= 0.5, name + ': ' + off.toFixed(1) + ' ticks off demo time at tick ' + f.tick);
		xs.push(f.got[1]);
	}
	return xs;
}
function played(name, times = 1) {
	const play = send(name);
	for (let i = 1; i <= times; i++) {
		shown.length = 0;
		until(times > 1 ? 'looped' : 'ended', i);
		const xs = check(play, name + ' ' + i);
		if (name === 'still') assert(xs.every((x) => x === 77), 'the static path moved');
		else assert(xs[xs.length - 1] - xs[0] > 15, name + ' stood still');
	}
}

if (what === 'paths') {
	// Behind (the last key), ahead (the first key), and right all along.
	// The script lets 10 frames pass before it reads the clocks.
	for (const [by, frames] of [[-5, 25], [5, 25], [0, 0]]) {
		fault = by;
		settle = frames;
		played('path');
		played('path');
		played('later');
		played('path');
		played('still');
		played('loop', 3);
		// A new Play in the middle of a running one.
		send('path');
		until('playing');
		for (let i = 0; i < 90; i++) frame();
		played('later');
	}
} else if (what === 'list') {
	const wait = (frames) => { for (let i = 0; i < frames; i++) frame(); };
	const said = (of) => acks.filter((a) => a.startsWith(of + ' ')).map((a) => a.split(' ')[1]);
	const hold = (paused) => post({ type: 'hold', paused });
	const other = 'C:\\other.dem';
	const pauses = () => ran.filter((c) => c === 'demo_pause').length;
	// Stands still for ten seconds, and the shot doesn't end.
	const stands = (play) => {
		const at = tick, x = shown[shown.length - 1].got;
		wait(10 * FPS);
		assert.strictEqual(tick, at, 'the demo moved');
		assert.deepStrictEqual(shown[shown.length - 1].got, x, 'the picture moved');
		assert(!said(play).includes('ended'), 'ended while held');
	};
	for (lag of [0, 20]) {
		// Nothing to hold yet, or any more.
		post({ type: 'stop' }); wait(1);
		hold(true); until('nothingplaying');
		// Sent paused: stands at the shot's start, then plays to the end.
		let play = { ...plays.path, paused: true }, of = post(play), before = pauses();
		until('paused');
		assert(tick >= play.start_tick && tick <= play.start_tick + 3 + 2 * lag, 'paused at ' + tick);
		assert.strictEqual(pauses() - before, 1, 'pauses sent');
		stands(of);
		shown.length = 0;
		hold(false); until('resumed'); until('ended', 1, of);
		assert(shown.filter((f) => f.tick <= play.end_tick).every((f) => f.got && Math.abs(f.got[0] * RATE - f.tick) <= 0.5));
		hold(true); until('paused');
		// Held during the seek: waits for the start. Then held on the way.
		play = send('path'); of = n;
		wait(3);
		hold(true); until('paused');
		assert(tick >= play.start_tick, 'held before the start');
		hold(false); until('resumed'); wait(30);
		hold(true); until('paused'); stands(of);
		hold(false); until('ended', 1, of);
		// Held so late that the demo stands past the end.
		send('path'); of = n;
		until('playing');
		while (tick < play.end_tick - 3) frame();
		const last = hold(true); until('paused'); stands(of);
		hold(false); until('ended', 1, of);
		assert.deepStrictEqual([said(last), said(n)], [['received', 'paused'], ['received', 'resumed']]);
		// The next shot, while this one stands.
		send('later'); of = n; until('playing'); hold(true); until('paused');
		send('path');
		until('ended');
		assert(said(of).includes('replaced') && !said(of).includes('ended'));
	}
	lag = 0;
	// Looking for a player: time held doesn't count.
	const gone = entities[1];
	delete entities[1];
	let of = post({ ...plays.pov, paused: true });
	until('paused');
	wait(10 * FPS);
	assert(!said(of).includes('noplayer'), 'gave up while held');
	hold(false); until('noplayer', 1, of); until('ended', 1, of);
	// A shot over before the limit says so too, and first.
	post({ ...plays.pov, end_tick: plays.pov.start_tick + 20 });
	until('ended');
	assert.deepStrictEqual(said(n).slice(-2), ['noplayer', 'ended']);
	entities[1] = gone;
	// All a shot of a list leaves in the folder: `a_long_list_keeps_the_folder_small`
	// (sightline-app) counts with these.
	send('path'); until('ended');
	for (const [name, words] of [['pov', ['onplayer']], ['path', []], ['pov', ['onplayer']]]) {
		of = post({ ...plays[name], keep_other_demo: true });
		until('ended'); wait(20);
		post({ ...plays.path, keep_other_demo: true }); until('ended');
		assert.deepStrictEqual(said(of).sort(), ['ended', 'playing', 'received', 'replaced', 'seeking', ...words].sort());
	}
	// Another demo loaded by hand is left alone, and plays on.
	send('path'); until('playing'); wait(20);
	demo = other; tick = 77; paused = false; ran.length = 0;
	until('otherdemo'); wait(60);
	assert(!paused && !said(n).includes('ended'));
	assert(!ran.some((c) => /^(demo_|playdemo)/.test(c)), ran.join(', '));
	post({ ...plays.path, keep_other_demo: true }); until('otherdemo'); wait(60);
	assert(demo === other && !paused);
	assert(!ran.some((c) => /^(demo_|playdemo)/.test(c)), ran.join(', '));
	// Without that wish it loads its own, as Play always did.
	send('path'); until('ended');
	assert.strictEqual(demo, plays.path.demo);
	// Stopped (twice) while the demo loads: it stands once it has loaded.
	loads = 300; demo = other; paused = false;
	send('path'); until('playdemo');
	post({ type: 'stop' }); wait(5); post({ type: 'stop' });
	while (demo === undefined) frame();
	wait(30);
	assert(paused && tick < 5, 'plays on after Stop');
	// Not when a new Play came after the Stop.
	demo = other; paused = false;
	send('path'); until('playdemo'); post({ type: 'stop' }); wait(5);
	send('path'); until('ended');
	// A shot that starts a little before the place the last one ended at:
	// the old place isn't taken for the new one, however long the seek is.
	for (const [frames, hung] of [[0, false], [5, false], [90, false], [90, true]]) {
		send('path'); until('ended');
		const goal = Math.floor(tick) - 30;
		seeks = frames; unseen = hung; landed = 0;
		post({ ...plays.path, seek_tick: goal, start_tick: goal + 16, end_tick: goal + 40 });
		until('playing');
		assert.strictEqual(landed, hung ? 2 : 1, 'played before the seek was through, after ' + frames);
		assert(tick < goal + 16, 'began late, at ' + (tick - goal));
		until('ended');
		assert(tick >= goal + 40 && tick < goal + 45, 'ended at ' + (tick - goal));
		seeks = 0;
	}
	// The same with so few frames that the first one after the jump is past
	// the old place again: no long wait for a jump that can't be seen.
	// (Below 10 fps any Play here times out: 10 frames are more than 64 ticks.)
	for (FPS of [60, 30, 12]) {
		for (let past = 0; past <= 64; past++) {
			send('path'); until('ended'); wait(5);
			const goal = Math.floor(tick) - past;
			landed = 0;
			post({ ...plays.path, seek_tick: goal, start_tick: goal + 64, end_tick: goal + 100 });
			until('received');
			const sent = now;
			until('playing');
			const at = past + ' ticks past the goal at ' + FPS + ' fps';
			assert(now - sent < 3000, 'waited ' + (now - sent) + ' ms, ' + at);
			assert.strictEqual(landed, 1, landed + ' jumps, ' + at);
			assert(tick < goal + 64, 'began late, ' + at);
			until('ended');
		}
	}
	FPS = 60;
	// A folder so full that listing it takes longer than the wait between
	// two listings: there are still quick frames in between.
	const listed = lists;
	listing = 150;
	wait(10 * FPS);
	assert(lists - listed > 50 && lists - listed < 5 * FPS, 'lists: ' + (lists - listed));
	listing = 0;
	// About one sign of life a second, whatever it does.
	const from = beats;
	wait(20 * FPS);
	assert(beats - from >= 18 && beats - from <= 21, 'beats: ' + (beats - from));
} else {
	fault = -5;
	settle = 25;
	for (const name of ['pov', 'follow', 'pov']) {
		send(name);
		until('ended');
	}
	assert.strictEqual(touched, 0, 'a player shot touched the campath');
	assert(acks.includes('1 onplayer') && acks.includes('3 onplayer'), acks.join(', '));
	assert(views.length > 100, 'no follow camera');
	console.log(JSON.stringify({ acks, ran, views }));
}
