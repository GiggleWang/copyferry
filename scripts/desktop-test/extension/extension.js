// Runs code inside the shell of the private test desktop. The only caller is
// `js` in scripts/desktop-test/lib.sh.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const INTERFACE = `<node><interface name="copyferry.Test">
  <method name="Run"><arg type="s" direction="in"/><arg type="s" direction="out"/></method>
</interface></node>`;
const AsyncFunction = (async () => {}).constructor;

class Desktop {
    constructor() {
        const seat = Clutter.get_default_backend().get_default_seat();
        this._pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        this._keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    }

    sleep(ms) {
        return new Promise(done => GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            done();
            return GLib.SOURCE_REMOVE;
        }));
    }

    async move(x, y) {
        this._pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
        await this.sleep(60);
    }

    async click(x, y) {
        await this.move(x, y);
        for (const state of [Clutter.ButtonState.PRESSED, Clutter.ButtonState.RELEASED]) {
            this._pointer.notify_button(GLib.get_monotonic_time(), 1, state);
            await this.sleep(40);
        }
    }

    async clickActor(actor) {
        const [x, y] = actor.get_transformed_position();
        const [w, h] = actor.get_transformed_size();
        await this.click(x + w / 2, y + h / 2);
    }

    /** Key names as in Clutter.KEY_*, or single characters. */
    async key(...names) {
        for (const name of names) {
            const value = Clutter[`KEY_${name}`] ?? Clutter.unicode_to_keysym(name.codePointAt(0));
            for (const state of [Clutter.KeyState.PRESSED, Clutter.KeyState.RELEASED]) {
                this._keyboard.notify_keyval(GLib.get_monotonic_time(), value, state);
                await this.sleep(25);
            }
        }
    }

    async shot(path) {
        const file = Gio.File.new_for_path(path);
        const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
        await new Promise((done, failed) => {
            const shooter = new Shell.Screenshot();
            shooter.screenshot(false, stream, (_, result) => {
                try {
                    done(shooter.screenshot_finish(result));
                } catch (e) {
                    failed(e);
                }
            });
        });
        stream.close(null);
    }

    /** The status icon of copyferry, or undefined. */
    icon() {
        return Object.entries(Main.panel.statusArea)
            .filter(([name]) => name.startsWith('appindicator-'))
            .map(([, icon]) => icon)
            .find(icon => icon._indicator?.id === 'copyferry');
    }

    /** The visible texts of an open menu, with their actors. */
    items(menu) {
        return menu._getMenuItems()
            .filter(i => i.visible && i.label)
            .map(i => ({text: i.label.text, item: i}))
            // Separators are items without a text.
            .filter(i => i.text);
    }

    windows() {
        return global.get_window_actors().map(a => a.meta_window)
            .filter(w => !w.skip_taskbar)
            .map(w => {
                const r = w.get_frame_rect();
                return {
                    title: w.title, class: w.wm_class, focus: w.has_focus(),
                    x: r.x, y: r.y, width: r.width, height: r.height,
                };
            });
    }
}

export default class TestExtension {
    enable() {
        this._desktop = new Desktop();
        this._object = Gio.DBusExportedObject.wrapJSObject(INTERFACE, this);
        this._object.export(Gio.DBus.session, '/copyferry/Test');
        this._name = Gio.bus_own_name_on_connection(
            Gio.DBus.session, 'copyferry.Test', Gio.BusNameOwnerFlags.NONE, null, null);
    }

    disable() {
        Gio.bus_unown_name(this._name);
        this._object.unexport();
        this._desktop = null;
    }

    async RunAsync([code], invocation) {
        let answer;
        try {
            const run = new AsyncFunction('d', 'Main', 'Clutter', 'Shell', 'St', 'Gio', 'GLib', code);
            const value = await run(this._desktop, Main, Clutter, Shell, St, Gio, GLib);
            answer = typeof value === 'string' ? value : JSON.stringify(value ?? null);
        } catch (e) {
            answer = `ERROR ${e}\n${e.stack}`;
        }
        invocation.return_value(new GLib.Variant('(s)', [answer]));
    }
}
