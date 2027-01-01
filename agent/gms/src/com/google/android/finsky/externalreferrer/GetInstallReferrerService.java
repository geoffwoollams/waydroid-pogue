package com.google.android.finsky.externalreferrer;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.IInterface;
import android.os.Parcel;
import android.os.RemoteException;

/**
 * Which advertisement led to an app's installation: none, in the Play Store's words for it.
 * Its class has the Play Store's name, since the client library asks for it by that.
 */
public class GetInstallReferrerService extends Service {
    private static final String INTERFACE = "com.google.android.finsky.externalreferrer.IGetInstallReferrerService";
    private static final int GET_REFERRER = IBinder.FIRST_CALL_TRANSACTION;

    @Override
    public IBinder onBind(Intent intent) {
        return new Referrer();
    }

    private static class Referrer extends Binder implements IInterface {
        Referrer() {
            attachInterface(this, INTERFACE);
        }

        @Override
        public IBinder asBinder() {
            return this;
        }

        @Override
        protected boolean onTransact(int code, Parcel data, Parcel reply, int flags) throws RemoteException {
            if (code != GET_REFERRER) {
                return super.onTransact(code, data, reply, flags);
            }
            data.enforceInterface(INTERFACE);
            Bundle none = new Bundle();
            none.putString("install_referrer", "utm_source=(not%20set)&utm_medium=(not%20set)");
            none.putLong("referrer_click_timestamp_seconds", 0);
            none.putLong("install_begin_timestamp_seconds", 0);
            reply.writeNoException();
            reply.writeTypedObject(none, 0);
            return true;
        }
    }
}
