package io.pogue.privatetest;

import android.app.Activity;
import android.content.BroadcastReceiver;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.media.AudioFormat;
import android.media.AudioRecord;
import android.media.MediaRecorder;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

/** Says what it hears and what is in the clipboard, when asked by a broadcast: <package>.HEAR, .READ, .WRITE (text). */
public class MainActivity extends Activity {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        setContentView(new TextView(this));
        IntentFilter filter = new IntentFilter();
        for (String what : new String[] {"HEAR", "READ", "WRITE"}) filter.addAction(getPackageName() + "." + what);
        registerReceiver(new BroadcastReceiver() {
            @Override public void onReceive(Context context, final Intent intent) {
                final String what = intent.getAction().substring(getPackageName().length() + 1);
                new Thread() {
                    @Override public void run() {
                        String said;
                        try {
                            said = what.equals("HEAR") ? hear() : what.equals("READ") ? read() : write(intent.getStringExtra("text"));
                        } catch (Exception e) {
                            said = "refused " + e;
                        }
                        Log.i("PrivateTest", intent.getStringExtra("id") + " " + said);
                    }
                }.start();
            }
        }, filter);
        Log.i("PrivateTest", "ready " + getPackageName());
    }

    /** The loudest of a second. */
    private String hear() {
        int rate = 44100, room = Math.max(AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT), 8192);
        AudioRecord r = new AudioRecord(MediaRecorder.AudioSource.MIC, rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT, room);
        boolean may = android.os.Build.VERSION.SDK_INT < 23 || checkSelfPermission("android.permission.RECORD_AUDIO") == 0;
        try {
            r.startRecording();
            short[] part = new short[2048];
            int most = 0, got = 0;
            while (got < rate) {
                int n = r.read(part, 0, part.length);
                if (n <= 0) return "error " + n;
                for (int i = 0; i < n; i++) most = Math.max(most, Math.abs(part[i]));
                got += n;
            }
            return (most > 100 ? "sound" : "silence") + " permission=" + may + " peak=" + most;
        } finally {
            r.release();
        }
    }

    private String read() {
        ClipData c = ((ClipboardManager) getSystemService(CLIPBOARD_SERVICE)).getPrimaryClip();
        if (c == null) return "nothing";
        String s = c.getItemAt(0).coerceToText(this).toString();
        return s.length() > 100 ? "long " + s.length() : "text " + s;
    }

    private String write(String text) {
        ((ClipboardManager) getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("test", text));
        return "written";
    }
}
