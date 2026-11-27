# Experiment: can any packet variant stop the I/Q stream faster than the ~15s timeout?
import socket, struct, time, sys, threading

RADIO = "192.168.1.199"
DISC_PORT = 50002
LISTEN_PORT = 50099
MAGIC = b"\xaa\x55\x55\xaa"

def pkt(cmd, payload=b""):
    return MAGIC + struct.pack(">H", cmd) + payload

s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.connect((RADIO, DISC_PORT))
ip = s.getsockname()[0]
s.close()
udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
udp.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
udp.bind(("0.0.0.0", LISTEN_PORT))
udp.settimeout(0.1)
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
iq_count = [0]
def eat_loop():
    while True:
        try:
            data, src = udp.recvfrom(2048)
            if len(data) >= 6 and struct.unpack(">H", data[4:6])[0] == 0x0202:
                last_iq[0] = time.time()
                iq_count[0] += 1
        except socket.timeout:
            pass
threading.Thread(target=eat_loop, daemon=True).start()
time.sleep(3)
print(f"streaming ({iq_count[0]} frames in 3s)", flush=True)

def try_variant(name, packet, port, wait=6.0):
    c0 = iq_count[0]
    tsend = time.time()
    udp.sendto(packet, (radio[0], port))
    print(f"sent {name} at t+0", flush=True)
    # watch for the stream to stop or redirect (no more frames for 1.2s)
    t = 0.0
    while t < wait:
        time.sleep(0.4)
        t = time.time() - tsend
        if time.time() - last_iq[0] > 1.2:
            print(f"  -> I/Q stopped {t:.1f}s after {name}!", flush=True)
            return True
    print(f"  -> still streaming after {wait:.0f}s ({iq_count[0]-c0} frames)", flush=True)
    return False

# v1: discovery with port 0
if try_variant("discovery port=0", pkt(0x0101, socket.inet_aton(ip) + struct.pack(">H", 0)), DISC_PORT):
    pass
else:
    # v2: discovery with empty payload
    if not try_variant("discovery empty payload", pkt(0x0101, b""), DISC_PORT):
        # v3: heartbeat with garbage payload
        if not try_variant("heartbeat garbage", pkt(0x0102, b"\xff" * 32), radio[1]):
            # v4: unknown command
            try_variant("unknown cmd 0x0109", pkt(0x0109, b""), radio[1])

# re-check: is the stream still alive overall?
time.sleep(2)
print(f"final: {'stream dead' if time.time() - last_iq[0] > 2 else 'stream alive'}", flush=True)
hb_stop.set()
print("done", flush=True)
