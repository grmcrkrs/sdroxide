# Inhibit-release timing: stream, stop heartbeats, probe key+tone+SWR every 2s.
import socket, struct, time, sys, threading
import serial
import numpy as np
import sounddevice as sd

RADIO = "192.168.1.199"
DISC_PORT = 50002
LISTEN_PORT = 50099
MAGIC = b"\xaa\x55\x55\xaa"
COM = "COM11"

def pkt(cmd, payload=b""):
    return MAGIC + struct.pack(">H", cmd) + payload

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
swr_q   = bytes([0xFE,0xFE,0x70,0xE0,0x15,0x12,0xFD])

def key_probe():
    """key briefly with tone, return True if SWR shows keyed power"""
    ser.reset_input_buffer()
    tone_on.set()
    time.sleep(0.15)
    ser.write(ptt_on)
    time.sleep(0.45)
    ser.write(swr_q)
    time.sleep(0.2)
    rep = ser.read(64)
    ser.write(ptt_off)
    tone_on.clear()
    idx = rep.find(bytes([0xFE,0xFE,0xE0,0x70,0x15,0x12]))
    val = rep[idx+6:idx+8] if idx >= 0 else b"\x00\x00"
    return any(b != 0 for b in val), val.hex()

# register as HDSDR client
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.connect((RADIO, DISC_PORT))
ip = s.getsockname()[0]
s.close()
udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
udp.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
udp.bind(("0.0.0.0", LISTEN_PORT))
udp.settimeout(0.2)
payload = socket.inet_aton(ip) + struct.pack(">H", LISTEN_PORT)
disc = pkt(0x0101, payload)
hb = pkt(0x0102)

radio = None
t0 = time.time()
while radio is None and time.time() - t0 < 10:
    udp.sendto(disc, (RADIO, DISC_PORT))
    try:
        data, src = udp.recvfrom(2048)
        if data[:4] == MAGIC and struct.unpack(">H", data[4:6])[0] == 0x0201:
            radio = (src[0], struct.unpack(">H", data[10:12])[0])
            print(f"radio at {radio}", flush=True)
    except socket.timeout:
        pass
if radio is None:
    print("no radio", flush=True); sys.exit(1)

hb_stop = threading.Event()
def hb_loop():
    while not hb_stop.is_set():
        udp.sendto(hb, radio)
        time.sleep(0.5)
threading.Thread(target=hb_loop, daemon=True).start()

last_iq = [time.time()]
def eat_loop():
    while True:
        try:
            data, src = udp.recvfrom(2048)
            if len(data) >= 6 and struct.unpack(">H", data[4:6])[0] == 0x0202:
                last_iq[0] = time.time()
        except socket.timeout:
            pass
udp.settimeout(0.1)
threading.Thread(target=eat_loop, daemon=True).start()

time.sleep(3)
ok, v = key_probe()
print(f"while streaming: swr={v} {'KEYED?!' if ok else 'inhibited (expected)'}", flush=True)

hb_stop.set()
T0 = time.time()
print("heartbeats stopped, probing release...", flush=True)
released = None
iq_stop_seen = None
for i in range(35):
    time.sleep(1.6)
    t = time.time() - T0
    if iq_stop_seen is None and time.time() - last_iq[0] > 1.0:
        iq_stop_seen = t
        print(f"t+{t:.1f}s: I/Q stream stopped", flush=True)
    ok, v = key_probe()
    state = "KEYED+POWER" if ok else "inhibited"
    print(f"t+{time.time()-T0:.1f}s: {state} (swr={v})", flush=True)
    if ok:
        released = time.time() - T0
        print(f"*** inhibit released ~t+{released:.1f}s after heartbeats stopped; I/Q stopped ~t+{iq_stop_seen:.1f}s" if iq_stop_seen else f"*** released ~t+{released:.1f}s", flush=True)
        break
if released is None:
    print("no release within window", flush=True)
ser.close()
print("done", flush=True)
