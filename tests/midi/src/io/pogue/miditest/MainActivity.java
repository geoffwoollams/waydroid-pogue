package io.pogue.miditest;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.midi.MidiDeviceInfo;
import android.media.midi.MidiInputPort;
import android.media.midi.MidiManager;
import android.media.midi.MidiOutputPort;
import android.media.midi.MidiReceiver;
import android.os.Bundle;
import android.os.Handler;
import android.util.Log;

import java.io.Closeable;
import java.util.ArrayList;
import java.util.List;

/** Opens every MIDI device there is, writes what it plays to the log, and plays it what it is told to. */
public class MainActivity extends Activity {
    private static final String TAG = "MidiTest";
    private MidiManager midi;
    private MidiInputPort input;
    private final List<Closeable> open = new ArrayList<>();
    private int lines;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        midi = (MidiManager) getSystemService(MIDI_SERVICE);
        Log.i(TAG, "ready feature=" + getPackageManager().hasSystemFeature("android.software.midi"));
        midi.registerDeviceCallback(new MidiManager.DeviceCallback() {
            @Override
            public void onDeviceAdded(MidiDeviceInfo info) {
                open(info);
            }

            @Override
            public void onDeviceRemoved(MidiDeviceInfo info) {
                Log.i(TAG, "removed " + info.getProperties().getString(MidiDeviceInfo.PROPERTY_NAME));
            }
        }, new Handler());
        for (MidiDeviceInfo info : midi.getDevices()) {
            open(info);
        }
        registerReceiver(new BroadcastReceiver() {
            @Override
            public void onReceive(Context context, Intent intent) {
                try {
                    if (intent.getAction().endsWith("CLOSE")) {
                        for (Closeable c : open) {
                            c.close();
                        }
                        Log.i(TAG, "closed");
                        return;
                    }
                    String hex = intent.getStringExtra("hex");
                    byte[] bytes = new byte[hex.length() / 2];
                    for (int i = 0; i < bytes.length; i++) {
                        bytes[i] = (byte) Integer.parseInt(hex.substring(i * 2, i * 2 + 2), 16);
                    }
                    long late = intent.getIntExtra("ms", 0) * 1000000L;
                    input.send(bytes, 0, bytes.length, late == 0 ? 0 : System.nanoTime() + late);
                    Log.i(TAG, "sent " + hex);
                } catch (Exception e) {
                    Log.e(TAG, "error", e);
                }
            }
        }, filter());
    }

    private static IntentFilter filter() {
        IntentFilter f = new IntentFilter("io.pogue.miditest.SEND");
        f.addAction("io.pogue.miditest.CLOSE");
        return f;
    }

    private void open(MidiDeviceInfo info) {
        Log.i(TAG, "device \"" + info.getProperties().getString(MidiDeviceInfo.PROPERTY_NAME) + "\" type=" + info.getType()
                + " in=" + info.getInputPortCount() + " out=" + info.getOutputPortCount());
        midi.openDevice(info, d -> {
            open.clear();
            input = d.openInputPort(0);
            open.add(input);
            for (int i = 0; i < info.getOutputPortCount(); i++) {
                MidiOutputPort port = d.openOutputPort(i);
                open.add(port);
                port.connect(new MidiReceiver() {
                    @Override
                    public void onSend(byte[] m, int offset, int count, long time) {
                        if (lines++ > 60) {
                            return;
                        }
                        StringBuilder s = new StringBuilder();
                        for (int j = 0; j < count; j++) {
                            s.append(String.format("%02X", m[offset + j]));
                        }
                        Log.i(TAG, "played " + s);
                    }
                });
            }
            open.add(d);
            Log.i(TAG, "opened");
        }, new Handler());
    }
}
