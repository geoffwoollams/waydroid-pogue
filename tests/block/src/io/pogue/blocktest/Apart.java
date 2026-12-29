package io.pogue.blocktest;

import android.app.Service;
import android.content.Intent;
import android.os.*;

/** A process of the app's that runs as another user. */
public class Apart extends Service {
    @Override
    public IBinder onBind(Intent i) {
        new Thread(() -> MainActivity.probe(this, "apart ")).start();
        return new Binder();
    }
}
