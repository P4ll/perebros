import io
import json
import os
import select
import socket
import subprocess
import tempfile
import unittest
import zipfile
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection
from pathlib import Path
from threading import Barrier
from urllib.parse import quote, urlsplit


BINARY = Path(os.environ.get('PEREBROS', Path(__file__).parent / 'target/release/perebros')).resolve()
TRANSFER = {'X-Transfer': '1'}


class TransferTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.home = Path(directory.name)
        self.inbox = self.home / 'Downloads' / 'Perebros'

    def start(self, *paths):
        process = subprocess.Popen(
            [BINARY, '--local', '--', *paths], cwd=self.home,
            env={**os.environ, 'HOME': str(self.home)},
            stdout=subprocess.PIPE, encoding='utf-8',
        )
        self.addCleanup(self.stop, process)
        self.assertTrue(select.select([process.stdout], [], [], 5)[0], 'Startup timed out')
        line = process.stdout.readline().strip()
        self.assertRegex(line, r'^Perebros: http://127\.0\.0\.1:\d+/$')
        self.mac = urlsplit(line.split(' ', 1)[1])
        pair = self.request(self.mac, 'pair')
        self.assertTrue(pair['qr'])
        self.phone = urlsplit(pair['url'])
        self.assertEqual(self.phone.hostname, '127.0.0.1')
        self.assertNotEqual(self.phone.port, self.mac.port)

    def stop(self, process):
        try:
            if hasattr(self, 'mac'):
                self.request(self.mac, 'stop', 'POST', status=204, **TRANSFER)
                self.assertEqual(process.wait(timeout=5), 0)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            process.stdout.close()

    def request(self, server, path, method='GET', body=None, status=200, **headers):
        with closing(HTTPConnection(server.netloc, timeout=5)) as conn:
            conn.request(method, path if path.startswith('/') else server.path + path, body, headers)
            with conn.getresponse() as response:
                self.assertEqual(response.status, status, f'{method} {path}')
                data = response.read()
                return json.loads(data) if response.headers.get_content_type() == 'application/json' else data

    def upload(self, server, name, body, status=200):
        return self.request(server, 'upload', 'POST', body, status,
                            **{'X-Filename': quote(name), **TRANSFER})

    def partial_upload(self, name):
        conn = HTTPConnection(self.phone.netloc, timeout=5)
        self.addCleanup(conn.close)
        conn.request('POST', self.phone.path + 'upload', b'first', {
            **TRANSFER, 'X-Filename': quote(name), 'Content-Length': '6', 'Connection': 'close',
        })
        return conn

    def shared_path(self, name, size=None):
        item, = self.request(self.phone, 'state')['files']
        self.assertEqual(item['name'], name)
        if size is not None:
            self.assertEqual(item['size'], size)
        return 'files/' + item['id']

    def revoke(self, path):
        self.request(self.mac, path, 'DELETE', status=204, **TRANSFER)
        self.request(self.phone, path, status=404)

    def subscribe(self, server):
        conn = HTTPConnection(server.netloc, timeout=5)
        self.addCleanup(conn.close)
        conn.request('GET', server.path + 'events')
        stream = conn.getresponse()
        self.addCleanup(stream.close)
        self.assertEqual(stream.headers.get_content_type(), 'text/event-stream')
        return stream

    def event(self, stream):
        line = stream.readline()
        self.assertTrue(line.startswith(b'data: '))
        self.assertEqual(stream.readline(), b'\n')
        return json.loads(line[6:])

    def test_folder_share_keeps_tree_and_originals_private_after_revoke(self):
        folder = self.home / 'Мои фото'
        album = folder / 'album'
        album.mkdir(parents=True)
        picture = album / 'image.jpg'
        picture.write_bytes(b'original')
        self.start(folder)
        path = self.shared_path('Мои фото.zip')
        with zipfile.ZipFile(io.BytesIO(self.request(self.phone, path))) as archive:
            name, = [name for name in archive.namelist() if name.endswith('album/image.jpg')]
            self.assertEqual(archive.read(name), b'original')
        self.revoke(path)
        self.assertEqual(picture.read_bytes(), b'original')

    def test_clipboard_shares_only_explicit_mac_text_with_browser_guests(self):
        self.start()
        link = 'https://example.org/фото?x=1&y=2'
        self.request(self.mac, 'text', 'POST', link.encode(), 204, **TRANSFER)
        message, = self.request(self.phone, 'state')['messages']
        self.assertEqual(message['text'], link)
        text = 'private note\nсообщение'
        self.request(self.phone, 'text', 'POST', text.encode(), 204, **TRANSFER)
        self.assertEqual(self.request(self.mac, 'state')['messages'][0]['text'], text)
        self.assertEqual(self.request(self.phone, 'state')['messages'], [message])
        self.request(self.mac, 'text/' + message['id'], 'DELETE', status=204, **TRANSFER)
        self.assertFalse(self.request(self.phone, 'state').get('messages'))

    def test_original_supports_simultaneous_downloads_and_survives_revoke(self):
        original = self.home / 'тест 1.bin'
        content = bytes(range(251)) * 4096
        original.write_bytes(content)
        self.start(original)
        path = self.shared_path(original.name, len(content))
        ready = Barrier(2, timeout=5)

        def download():
            ready.wait()
            return self.request(self.phone, path)

        with ThreadPoolExecutor(max_workers=2) as pool:
            downloads = [pool.submit(download) for _ in range(2)]
            for result in downloads:
                self.assertEqual(result.result(), content)
        self.revoke(path)
        self.assertEqual(original.read_bytes(), content)

    def test_download_ranges_after_interruption(self):
        self.start()
        data = bytes(range(251)) * 5000
        item = self.upload(self.mac, 'film.bin', data)
        path = self.phone.path + 'files/' + item['id']
        with closing(HTTPConnection(self.phone.netloc, timeout=5)) as conn:
            conn.request('GET', path, headers={'Range': 'bytes=0-524288'})
            with conn.getresponse() as response:
                self.assertEqual(response.status, 206)
                self.assertEqual(response.getheader('Content-Range'), f'bytes 0-524288/{len(data)}')
                etag = response.getheader('ETag')
                first = response.read()
        rest = self.request(self.phone, path, Range='bytes=524289-', status=206, **{'If-Range': etag})
        self.assertEqual(self.request(self.phone, path, Range='bytes=10-', **{'If-Range': '"stale"'}), data)
        self.assertEqual(first + rest, data)
        self.assertEqual(self.request(self.phone, path, Range='bytes=-3', status=206), data[-3:])
        for value in (f'bytes={len(data)}-', 'bytes=7-6', 'bytes=-0', 'bytes=0-1,4-5'):
            self.request(self.phone, path, Range=value, status=416)

    def test_cannot_resume_across_edits_to_the_original(self):
        original = self.home / 'draft.txt'
        original.write_bytes(b'first')
        self.start(original)
        path = self.shared_path(original.name)
        self.assertEqual(self.request(self.phone, path, Range='bytes=0-1', status=206), b'fi')
        modified = original.stat().st_mtime + 5
        original.write_bytes(b'later')
        os.utime(original, (modified, modified))
        self.request(self.phone, path, Range='bytes=2-', status=409)

    def test_speed_probes_are_bounded_and_never_publish_files(self):
        self.start()
        size = 65539
        data = self.request(self.phone, f'speed/{size}')
        self.assertEqual(len(data), size)
        self.request(self.phone, 'speed', 'POST', data, status=204, **TRANSFER)
        self.request(self.phone, 'speed', 'POST', data, status=403)
        self.request(self.phone, 'speed', 'POST', b'', status=400, **TRANSFER)
        self.request(self.phone, 'speed', 'POST', b'', status=400,
                     **{'Content-Length': '8000001', **TRANSFER})
        for invalid in ('0', '8000001', 'one'):
            self.request(self.phone, 'speed/' + invalid, status=400)
        self.request(self.mac, 'speed/1', status=404)
        self.request(self.phone, '/speed/1', status=404)
        state = self.request(self.mac, 'state')
        self.assertEqual(state['files'], [])
        self.assertEqual(state['received'], [])
        self.assertFalse(self.inbox.exists())

    def test_native_pairing_and_control_are_not_exposed_over_wifi_http(self):
        self.start()
        for path in ('pair', 'devices', 'history', 'sync/list', 'photos/2026-12',
                     'drive/start', 'uploads/' + 'f' * 32):
            self.request(self.phone, path, status=404)
        for path in ('pair', 'android', 'direct', 'restore', 'choose', 'stop'):
            self.request(self.phone, path, 'POST', status=404, **TRANSFER)
        self.request(self.phone, 'android', 'DELETE', status=404, **TRANSFER)
        self.request(self.phone, 'upload', 'POST', b'x', status=400, **{
            'X-Filename': 'partial.bin', 'X-Upload-Id': 'a' * 32,
            'Content-Range': 'bytes 0-0/2', **TRANSFER,
        })
        self.assertFalse(self.inbox.exists())

    def test_phone_uploads_survive_name_collisions_and_stay_private(self):
        self.start()
        self.upload(self.phone, 'Фото.jpg', b'original')
        self.upload(self.phone, 'Фото.jpg', b'')
        self.assertEqual((self.inbox / 'Фото.jpg').read_bytes(), b'original')
        self.assertEqual((self.inbox / 'Фото (1).jpg').read_bytes(), b'')
        self.assertEqual(self.request(self.mac, 'state')['received'][0]['name'], 'Фото (1).jpg')
        phone = self.request(self.phone, 'state')
        self.assertEqual(phone['files'], [])
        self.assertNotIn('received', phone)

    def test_live_updates_connect_and_revoke(self):
        self.start()
        desktop = self.subscribe(self.mac)
        self.assertFalse(self.event(desktop)['connected'])
        phone = self.subscribe(self.phone)
        self.assertEqual(self.event(phone)['files'], [])
        self.assertTrue(self.event(desktop)['connected'])

        content = bytes(range(256)) * 1025
        item = self.upload(self.mac, 'мой файл.bin', content)
        self.assertEqual(self.event(phone)['files'], [item])
        path = self.shared_path('мой файл.bin', len(content))
        self.request(self.phone, path, 'DELETE', status=404, **TRANSFER)
        self.assertEqual(self.request(self.phone, path), content)
        self.revoke(path)
        self.assertEqual(self.event(phone)['files'], [])

    def test_unfinished_upload_does_not_block_or_overwrite_another(self):
        self.start()
        slow = self.partial_upload('same.txt')
        fast = self.upload(self.phone, 'same.txt', b'second')
        self.assertEqual((self.inbox / fast['name']).read_bytes(), b'second')
        self.assertEqual(self.request(self.mac, 'state')['received'], [fast])
        slow.send(b'!')
        with slow.getresponse() as response:
            self.assertEqual(response.status, 200)
            first = json.load(response)
        self.assertEqual((self.inbox / first['name']).read_bytes(), b'first!')
        self.assertEqual((self.inbox / fast['name']).read_bytes(), b'second')

    def test_interrupted_upload_is_not_published(self):
        self.start()
        conn = self.partial_upload('broken.txt')
        conn.sock.shutdown(socket.SHUT_WR)
        # Wait for the server to finish handling the short body, with or without an error reply.
        try:
            while conn.sock.recv(4096):
                pass
        except ConnectionResetError:
            pass
        self.assertEqual(self.request(self.mac, 'state')['received'], [])
        self.assertFalse((self.inbox / 'broken.txt').exists())

    def test_rejects_unpaired_access_and_invalid_paths(self):
        self.start()
        self.request(self.phone, '/state', status=404)
        self.request(self.phone, 'upload', 'POST', b'', status=400,
                     **{'Transfer-Encoding': 'chunked', 'X-Filename': 'bad', **TRANSFER})
        self.request(self.mac, 'state', status=404, Host='example.org')
        self.request(self.mac, 'stop', 'POST', status=403)
        outside = self.home / 'test'
        for name in ('../test', str(outside), 'a\\b', '..', 'bad\x00name'):
            self.upload(self.phone, name, b'bad', status=400)
        self.assertFalse(outside.exists())
        self.assertFalse(self.inbox.exists())
