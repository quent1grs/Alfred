from datetime import datetime, timedelta
from zoneinfo import ZoneInfo

from connectors.calendar import find_conflicts
from connectors.calendar_ics import ics_to_events
from connectors.gmail_imap import parse_fetch, parse_special_folders

TZ = ZoneInfo("Europe/Paris")

ICS = """BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//Google Inc//Google Calendar 70.9054//EN
BEGIN:VEVENT
UID:standup@google.com
DTSTART;TZID=Europe/Paris:20261116T093000
DTEND;TZID=Europe/Paris:20261116T100000
RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR
SUMMARY:Standup
END:VEVENT
BEGIN:VEVENT
UID:dentiste@google.com
DTSTART:20261124T084500Z
DTEND:20261124T094500Z
SUMMARY:Dentiste
LAST-MODIFIED:20261120T100000Z
END:VEVENT
BEGIN:VEVENT
UID:refuse@google.com
DTSTART:20261124T083000Z
DTEND:20261124T090000Z
SUMMARY:Réunion refusée
ATTENDEE;PARTSTAT=DECLINED:mailto:moi@gmail.com
ATTENDEE;PARTSTAT=ACCEPTED:mailto:collegue@exemple.fr
END:VEVENT
BEGIN:VEVENT
UID:conge@google.com
DTSTART;VALUE=DATE:20261124
DTEND;VALUE=DATE:20261125
SUMMARY:Journée off
END:VEVENT
END:VCALENDAR
""".encode()


def test_ics_expands_recurrence_and_detects_conflicts():
    start = datetime(2026, 11, 23, tzinfo=TZ)
    events = ics_to_events(ICS, start, start + timedelta(days=2), TZ, "moi@gmail.com")
    titles = [e["summary"] for e in events]
    assert titles.count("Standup") == 2                       # lundi + mardi dépliés
    assert len({e["id"] for e in events}) == len(events)      # chaque occurrence a son id
    conflicts = find_conflicts(events)
    pairs = {tuple(sorted((a["summary"], b["summary"]))) for a, b in conflicts}
    # Standup 9h30-10h vs Dentiste 9h45-10h45 (heure de Paris) ; la réunion déclinée et la journée off sont ignorées
    assert pairs == {("Dentiste", "Standup")}


def test_imap_special_folders_language_independent():
    lines = [b'(\\HasNoChildren) "/" "INBOX"',
             b'(\\All \\HasNoChildren) "/" "[Gmail]/Tous les messages"',
             b'(\\Drafts \\HasNoChildren) "/" "[Gmail]/Brouillons"']
    f = parse_special_folders(lines)
    assert f["\\All"] == '"[Gmail]/Tous les messages"' and f["\\Drafts"] == '"[Gmail]/Brouillons"'


def test_imap_fetch_parsing():
    raw = (b"From: Agence <agence@immo.fr>\r\nSubject: =?utf-8?q?Contrat_=C3=A0_signer?=\r\n"
           b"Date: Mon, 23 Nov 2026 10:00:00 +0100\r\nMessage-ID: <abc@immo.fr>\r\n"
           b"Content-Type: text/html; charset=utf-8\r\n\r\n<p>Merci de <b>signer</b> avant demain.</p>")
    data = [(b'1 (UID 42 X-GM-MSGID 1801 X-GM-THRID 1800 X-GM-LABELS ("\\\\Inbox" "Perso") BODY[]<0> {200}', raw), b")"]
    m = parse_fetch(data)[0]
    assert (m["uid"], m["id"], m["thread_id"]) == ("42", "1801", "1800")
    assert m["subject"] == "Contrat à signer" and m["snippet"] == "Merci de signer avant demain."
    assert m["message_id_header"] == "<abc@immo.fr>" and m["date"].year == 2026
