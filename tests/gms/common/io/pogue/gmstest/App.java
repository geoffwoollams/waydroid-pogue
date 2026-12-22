package io.pogue.gmstest;

import android.app.Application;

public class App extends Application {
    @Override
    public void onCreate() {
        super.onCreate();
        Variant.start(this);
    }
}
