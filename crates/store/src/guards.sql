-- REPLACE can bypass DELETE triggers on another connection.
CREATE TRIGGER chats_insert BEFORE INSERT ON chats
WHEN EXISTS(SELECT 1 FROM chats WHERE id = NEW.id AND state = 'deleted')
BEGIN SELECT RAISE(ABORT, 'a deleted chat can never change'); END;

CREATE TRIGGER chats_update BEFORE UPDATE ON chats
WHEN OLD.state = 'deleted'
BEGIN SELECT RAISE(ABORT, 'a deleted chat can never change'); END;

CREATE TRIGGER chats_renumber BEFORE UPDATE ON chats
WHEN NEW.id IS NOT OLD.id
BEGIN SELECT RAISE(ABORT, 'a chat keeps its number'); END;

CREATE TRIGGER chats_delete BEFORE DELETE ON chats
WHEN EXISTS(SELECT 1 FROM chats WHERE (id = OLD.id OR id IN (SELECT child FROM chat_links WHERE parent=OLD.id)) AND state = 'deleted')
BEGIN SELECT RAISE(ABORT, 'a deleted chat can never change'); END;

CREATE TRIGGER sources_insert BEFORE INSERT ON sources
BEGIN
  SELECT RAISE(ABORT,'a deleted chat can never change')
    WHERE EXISTS(SELECT 1 FROM chats WHERE id=NEW.chat_id AND state='deleted');
  SELECT RAISE(ABORT,'cannot replace a captured source')
    WHERE EXISTS(SELECT 1 FROM sources WHERE source_key=NEW.source_key OR (store,id)=(NEW.store,NEW.id));
END;

CREATE TRIGGER sources_update BEFORE UPDATE ON sources
BEGIN
  SELECT RAISE(ABORT,'a deleted chat can never change')
    WHERE EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id IN (OLD.chat_id,NEW.chat_id));
  SELECT RAISE(ABORT,'cannot change source identity')
    WHERE (NEW.source_key,NEW.store,NEW.id) IS NOT (OLD.source_key,OLD.store,OLD.id);
  SELECT RAISE(ABORT,'cannot move a source with saved messages')
    WHERE OLD.chat_id<>NEW.chat_id AND EXISTS(SELECT 1 FROM blocks WHERE chat_id=OLD.chat_id);
END;

CREATE TRIGGER sources_delete BEFORE DELETE ON sources
BEGIN SELECT RAISE(ABORT,'cannot discard a captured source'); END;

CREATE TRIGGER links_insert BEFORE INSERT ON chat_links
WHEN EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id=NEW.child)
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;
CREATE TRIGGER links_update BEFORE UPDATE ON chat_links
WHEN EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id IN (OLD.child,NEW.child))
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;
CREATE TRIGGER links_delete BEFORE DELETE ON chat_links
WHEN EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id=OLD.child)
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;

CREATE TRIGGER blocks_insert BEFORE INSERT ON blocks
WHEN EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND (id=NEW.chat_id OR id=(SELECT chat_id FROM blocks WHERE id=NEW.id)))
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;
CREATE TRIGGER blocks_update BEFORE UPDATE ON blocks
WHEN NEW.id<>OLD.id OR EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id IN (OLD.chat_id,NEW.chat_id))
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;
CREATE TRIGGER blocks_delete BEFORE DELETE ON blocks
WHEN EXISTS(SELECT 1 FROM chats WHERE state='deleted' AND id=OLD.chat_id)
BEGIN SELECT RAISE(ABORT,'a deleted chat can never change'); END;

CREATE TRIGGER entries_insert BEFORE INSERT ON entries
WHEN EXISTS(SELECT 1 FROM entries WHERE id=NEW.id OR (block_id=NEW.block_id AND slot=NEW.slot))
 OR EXISTS(SELECT 1 FROM blocks b JOIN chats c ON c.id=b.chat_id WHERE b.id=NEW.block_id AND c.state='deleted')
BEGIN SELECT RAISE(ABORT,'cannot replace captured entries'); END;
CREATE TRIGGER entries_update BEFORE UPDATE ON entries
BEGIN SELECT RAISE(ABORT,'cannot change captured entries'); END;
CREATE TRIGGER entries_delete BEFORE DELETE ON entries
WHEN EXISTS(SELECT 1 FROM blocks WHERE id=OLD.block_id)
BEGIN SELECT RAISE(ABORT,'cannot discard individual entries'); END;

CREATE TRIGGER block_texts_update BEFORE UPDATE ON block_texts
BEGIN SELECT RAISE(ABORT,'cannot move shared text'); END;
CREATE TRIGGER block_texts_delete BEFORE DELETE ON block_texts
WHEN EXISTS(SELECT 1 FROM blocks WHERE id=OLD.block_id)
BEGIN SELECT RAISE(ABORT,'cannot discard a shared text reference'); END;
CREATE TRIGGER release_text AFTER DELETE ON block_texts
BEGIN
  DELETE FROM texts WHERE id=OLD.text_id AND NOT EXISTS(SELECT 1 FROM block_texts WHERE text_id=OLD.text_id);
END;

CREATE TRIGGER texts_insert BEFORE INSERT ON texts
WHEN EXISTS(SELECT 1 FROM texts WHERE id=NEW.id)
BEGIN SELECT RAISE(ABORT,'cannot replace shared text'); END;
CREATE TRIGGER texts_update BEFORE UPDATE ON texts
BEGIN SELECT RAISE(ABORT,'cannot change shared text'); END;
CREATE TRIGGER texts_delete BEFORE DELETE ON texts
WHEN EXISTS(SELECT 1 FROM block_texts WHERE text_id=OLD.id)
BEGIN SELECT RAISE(ABORT,'cannot discard shared text'); END;
