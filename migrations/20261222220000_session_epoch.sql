-- Which generation of the account's credentials is current. A session carries the
-- session_epoch it was issued under and a reset link the password_epoch, and each
-- stops working once its number moves. A new password moves both. Signing out
-- everywhere moves only the first: a reset link is the owner's way back in.
ALTER TABLE users
    ADD COLUMN session_epoch INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN password_epoch INTEGER NOT NULL DEFAULT 0;
