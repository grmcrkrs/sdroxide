# Meter scan: key with tone, query all TX meter types, compare keyed vs unkeyed.
import time, sys, threading
import serial
import numpy as np
import sounddevice as sd

COM = "COM11"
dev = None
for i, d in enumerate(sd.query_devices()):
    if "USB Audio Device" in d["name"] and d["max_output_channels"] > 0:
        dev = i; break

SR = 48000
tone_on = threading.Event()
def tone_loop():
    t = 0
    with sd.OutputStream(device=dev, samplerate=SR, channels=2, dtype="float32") as st:
        while True:
            tone_on.wait()
            while tone_on.is_set():
                n = 480
                x = 0.4 * np.sin(2 * np.pi * 1000 * (t + np.arange(n)) / SR)
                t += n
                st.write(np.column_stack([x, x]).astype(np.float32))
            time.sleep(0.05)
threading.Thread(target=tone_loop, daemon=True).start()

ser = serial.Serial(COM, 115200, timeout=0.15)
ptt_on  = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x01,0xFD])
ptt_off = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x00,0xFD])
names = {0x11:"Po",0x12:"SWR",0x13:"ALC",0x14:"COMP",0x15:"VD",0x16:"ID",0x02:"S"}

def q(sub):
    ser.reset_input_buffer()
    ser.write(bytes([0xFE,0xFE,0x70,0xE0,0x15,sub,0xFD]))
    time.sleep(0.18)
    rep = ser.read(64)
    idx = rep.find(bytes([0xFE,0xFE,0xE0,0x70,0x15,sub]))
    if idx >= 0:
        return rep[idx+6:idx+9].hex()
    return "--"

def scan(tag):
    out = []
    for sub in sorted(names):
        out.append(f"{names[sub]}={q(sub)}")
    print(f"{tag}: {' '.join(out)}", flush=True)

scan("unkeyed   ")
tone_on.set()
time.sleep(0.3)
ser.write(ptt_on)
time.sleep(0.3)
scan("keyed+tone")
time.sleep(1.5)
scan("keyed+tone")
ser.write(ptt_off)
tone_on.clear()
time.sleep(0.5)
scan("unkeyed   ")
ser.close()
print("done", flush=True)
