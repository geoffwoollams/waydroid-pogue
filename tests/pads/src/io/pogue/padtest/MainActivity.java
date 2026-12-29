package io.pogue.padtest;

import android.app.Activity;
import android.graphics.Color;
import android.hardware.input.InputManager;
import android.os.Bundle;
import android.util.Log;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.widget.TextView;

import java.util.TreeSet;

/** Writes to the log what the controllers do, as a game hears of it. */
public class MainActivity extends Activity implements InputManager.InputDeviceListener {
    private static int starts;
    private final TreeSet<String> held = new TreeSet<>();
    private float x;
    private TextView view;

    private void say(String what) {
        Log.i("PadTest", what + ", held " + held + ", x " + Math.round(x * 100) + ", pads " + pads());
        view.setText(what + "\n" + held);
    }

    private static boolean isPad(InputDevice d) {
        return d != null && d.supportsSource(InputDevice.SOURCE_GAMEPAD);
    }

    private static int pads() {
        int n = 0;
        for (int id : InputDevice.getDeviceIds()) {
            n += isPad(InputDevice.getDevice(id)) ? 1 : 0;
        }
        return n;
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        view = new TextView(this);
        view.setTextSize(32);
        view.setTextColor(Color.WHITE);
        view.setBackgroundColor(Color.rgb(40, 60, 110));
        setContentView(view);
        getSystemService(InputManager.class).registerInputDeviceListener(this, null);
        say("start " + ++starts);
    }

    @Override protected void onDestroy() {
        getSystemService(InputManager.class).unregisterInputDeviceListener(this);
        super.onDestroy();
    }

    @Override public boolean dispatchKeyEvent(KeyEvent e) {
        if (e.getRepeatCount() == 0) {
            String key = KeyEvent.keyCodeToString(e.getKeyCode()).replace("KEYCODE_", "");
            boolean down = e.getAction() == KeyEvent.ACTION_DOWN;
            if (down) held.add(key); else held.remove(key);
            say((down ? "down " : e.isCanceled() ? "cancelled " : "up ") + key);
        }
        return true;
    }

    @Override public boolean dispatchGenericMotionEvent(MotionEvent e) {
        if (e.isFromSource(InputDevice.SOURCE_JOYSTICK)) {
            x = e.getAction() == MotionEvent.ACTION_CANCEL ? 0 : e.getAxisValue(MotionEvent.AXIS_X);
            say("stick");
        }
        return true;
    }

    @Override public void onInputDeviceAdded(int id) { say("added"); }
    @Override public void onInputDeviceRemoved(int id) { say("removed"); }
    @Override public void onInputDeviceChanged(int id) { say("changed"); }
}
