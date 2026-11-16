import sys, os
from pypdf import PdfReader
from asn1crypto import cms


def ber_end(d, o):
    t = d[o]; o += 1
    if (t & 0x1f) == 0x1f:
        while d[o] & 0x80:
            o += 1
        o += 1
    l = d[o]; o += 1
    if l == 0x80:
        while True:
            if d[o] == 0 and d[o + 1] == 0:
                return o + 2
            o = ber_end(d, o)
    elif l & 0x80:
        n = l & 0x7f
        ln = int.from_bytes(d[o:o + n], 'big')
        o += n
        return o + ln
    else:
        return o + l


def certs_from_pdf(path):
    r = PdfReader(path)
    out = []
    for pg in r.pages:
        annots = pg.get('/Annots')
        if not annots:
            continue
        for a in annots.get_object():
            try:
                v = a.get_object().get('/V')
                if not v:
                    continue
                c = v.get_object().get('/Contents')
                if c is None:
                    continue
                raw = c if isinstance(c, bytes) else c.get_data()
                ci = cms.ContentInfo.load(raw[:ber_end(raw, 0)])
                sd = ci['content']
                for ch in (sd['certificates'] or []):
                    tbs = ch.chosen['tbs_certificate']
                    out.append((tbs['subject'].native, tbs['issuer'].native, ch.chosen.dump()))
            except Exception:
                continue
    return out


seen = set()
for p in sys.argv[1:]:
    try:
        cs = certs_from_pdf(p)
    except Exception:
        continue
    for subj, iss, der in cs:
        s = subj.get('common_name', '')
        i = iss.get('common_name', '')
        if 'NJCA' not in str(subj) and 'NJCA' not in str(iss):
            continue
        key = (str(subj), str(iss))
        if key in seen:
            continue
        seen.add(key)
        print(f"{os.path.basename(p)} | subject={s} | issuer={i} | self={s == i} | len={len(der)}")
        # 自签（根）证书保存出来
        if s == i:
            out = os.path.join('certs', 'found_' + (s or 'root').replace(' ', '_') + '.cer')
            os.makedirs('certs', exist_ok=True)
            open(out, 'wb').write(der)
            print("   saved:", out)
