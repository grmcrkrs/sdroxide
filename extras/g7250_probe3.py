# v3: end-to-end probe - tone into USB audio + CI-V PTT + power readback.
# Phase A: control with no stream. Phase B: with the I/Q stream active.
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

# find the USB audio output
dev = None
for i, d in enumerate(sd.query_devices()):
    if "USB Audio Device" in d["name"] and d["max_output_channels"] > 0:
        dev = i
        print(f"usb audio out: [{i}] {d['name']}", flush=True)
        break
if dev is None:
    print("no USB audio output found", flush=True)
    sys.exit(1)

SR = 48000
tone_on = threading.Event()
def tone_loop():
    t = 0
    with sd.OutputStream(device=dev, samplerate=SR, channels=2, dtype="float32") as st:
        while True:
            tone_on.wait()
            while tone_on.is_set():
                n = 480
                x = 0.3 * np.sin(2 * np.pi * 1000 * (t + np.arange(n)) / SR)
                t += n
                st.write(np.column_stack([x, x]).astype(np.float32))
            time.sleep(0.05)
th = threading.Thread(target=tone_loop, daemon=True)
th.start()

ser = serial.Serial(COM, 115200, timeout=0.3)
ptt_on  = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x01,0xFD])
ptt_off = bytes([0xFE,0xFE,0x70,0xE0,0x1C,0x00,0x00,0xFD])
po_q    = bytes([0xFE,0xFE,0x70,0xE0,0x15,0x11,0xFD])

def parse_po(rep):
    idx = rep.find(bytes([0xFE,0xFE,0xE0,0x70,0x15,0x11]))
    if idx >= 0 and len(rep) >= idx + 9:
        return rep[idx+6:idx+8]
    return None

def keyed_tone_test(tag, secs=2.0):
    ser.reset_input_buffer()
    tone_on.set()
    time.sleep(0.3)
    ser.write(ptt_on)
    best = None
    end = time.time() + secs
    while time.time() < end:
        time.sleep(0.3)
        ser.write(po_q)
        time.sleep(0.25)
        rep = ser.read(64)
        po = parse_po(rep)
        if po is not None and (best is None or po > best):
            best = po
    ser.write(ptt_off)
    tone_on.clear()
    time.sleep(0.3)
    txt = best.hex() if best is not None else "??"
    powered = best is not None and any(b != 0 for b in best)
    print(f"{tag}: po={txt} -> {'POWER!' if powered else 'no power'}", flush=True)
    return powered

print("=== control: tone+key with NO stream ===", flush=True)
ctrl = keyed_tone_test("control")
print(f"control {'keys with power - end-to-end path works' if ctrl else 'no power even without stream - investigate audio path'}", flush=True)

# phase B: stream active
ip = None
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

stop_hb = threading.Event()
def hb_loop():
    while not stop_hb.is_set():
        udp.sendto(hb, radio)
        time.sleep(0.5)
h = threading.Thread(target=hb_loop, daemon=True)
h.start()
time.sleep(3)
print("stream active. testing tone+key WHILE STREAMING", flush=True)
streaming = keyed_tone_test("while streaming")
print(f"{'!!! radio TX WORKS WHILE STREAMING - no inhibit at all' if streaming else 'inhibited while streaming - confirm stream-dead release'}", flush=True)

if not streaming:
    stop_hb.set()
    T0 = time.time()
    print("heartbeats stopped, retesting every 5s...", flush=True)
    for i in range(15):
        time.sleep(4.5)
        if keyed_tone_test(f"t+{time.time()-T0:.0f}s", secs=1.5):
            print(f"*** t+{time.time()-T0:.0f}s: TX works - inhibit released", flush=True)
            break
ser.close()
print("done", flush=True)
