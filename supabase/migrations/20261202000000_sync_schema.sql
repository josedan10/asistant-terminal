-- Rook sync schema (phase 5D). Applies to a Supabase project (auth.users, auth.uid(), the
-- anon / authenticated / service_role roles already exist there) and, for tests, to the plain
-- Postgres shim in supabase/tests/00_shim.sql.
--
-- Design rules:
--   * Every table has row level security, and clients (anon, authenticated) get only the grants
--     below, never the platform's blanket default grants.
--   * Secrets (device token hashes, pairing code hashes) live in their own tables that no client
--     role can read or write. Only the relay (service_role) touches them, through the functions.
--   * Anything that changes security state (creating a pairing, redeeming it, revoking a device)
--     is a function that does exactly that, not a table update a client could bend.
--   * The relay keeps no board data: there is no snapshot or command table on purpose. The cloud
--     holds who the user's computers are, which projects they registered, and a command audit.

-- ---------------------------------------------------------------------------------------------
-- Tables
-- ---------------------------------------------------------------------------------------------

create table public.profiles (
  id         uuid primary key references auth.users (id) on delete cascade,
  created_at timestamptz not null default now()
);

create table public.devices (
  id         uuid primary key default gen_random_uuid(),
  user_id    uuid not null references auth.users (id) on delete cascade,
  name       text not null check (char_length(name) between 1 and 64),
  kind       text not null default 'computer' check (kind in ('computer')),
  created_at timestamptz not null default now(),
  last_seen  timestamptz,
  revoked_at timestamptz
);
create index devices_user_id on public.devices (user_id);

-- sha256 (hex) of a computer's device token. The token itself is never stored.
create table public.device_secrets (
  device_id  uuid primary key references public.devices (id) on delete cascade,
  token_hash text not null unique check (token_hash ~ '^[0-9a-f]{64}$')
);

create table public.pairings (
  id          uuid primary key default gen_random_uuid(),
  user_id     uuid not null references auth.users (id) on delete cascade,
  device_name text not null check (char_length(device_name) between 1 and 64),
  created_at  timestamptz not null default now(),
  expires_at  timestamptz not null,
  used_at     timestamptz
);
create index pairings_user_id on public.pairings (user_id);

-- sha256 (hex) of a one-time pairing code. The code itself is never stored.
create table public.pairing_secrets (
  pairing_id uuid primary key references public.pairings (id) on delete cascade,
  code_hash  text not null unique check (code_hash ~ '^[0-9a-f]{64}$')
);

-- The projects a computer allows remote work on (the directory stays on the computer).
create table public.projects (
  id         uuid primary key default gen_random_uuid(),
  user_id    uuid not null references auth.users (id) on delete cascade,
  device_id  uuid not null references public.devices (id) on delete cascade,
  name       text not null check (char_length(name) between 1 and 80),
  created_at timestamptz not null default now(),
  unique (device_id, name)
);
create index projects_user_id on public.projects (user_id);

-- Every remote command, as the relay saw it (the computer keeps its own copy too).
create table public.audit_log (
  id         bigint generated always as identity primary key,
  user_id    uuid not null references auth.users (id) on delete cascade,
  device_id  uuid references public.devices (id) on delete set null,
  command_id text not null check (char_length(command_id) <= 128),
  kind       text not null check (kind in ('approve', 'deny', 'stop', 'kill', 'stop_all', 'unknown')),
  target     text check (char_length(target) <= 128),
  ok         boolean not null,
  reason     text check (char_length(reason) <= 500),
  ts         timestamptz not null default now()
);
create index audit_log_user_ts on public.audit_log (user_id, ts desc);

-- ---------------------------------------------------------------------------------------------
-- Row level security
-- ---------------------------------------------------------------------------------------------

alter table public.profiles        enable row level security;
alter table public.devices         enable row level security;
alter table public.device_secrets  enable row level security;
alter table public.pairings        enable row level security;
alter table public.pairing_secrets enable row level security;
alter table public.projects        enable row level security;
alter table public.audit_log       enable row level security;

-- Start from nothing: platforms grant new tables to anon/authenticated by default.
revoke all on public.profiles, public.devices, public.device_secrets, public.pairings,
  public.pairing_secrets, public.projects, public.audit_log from anon, authenticated;
revoke all on sequence public.audit_log_id_seq from anon, authenticated;

-- profiles: read your own.
grant select on public.profiles to authenticated;
create policy profiles_select_own on public.profiles
  for select to authenticated using (id = (select auth.uid()));

-- devices: read your own; rename your own. Revoking goes through revoke_device().
grant select on public.devices to authenticated;
grant update (name) on public.devices to authenticated;
create policy devices_select_own on public.devices
  for select to authenticated using (user_id = (select auth.uid()));
create policy devices_rename_own on public.devices
  for update to authenticated
  using (user_id = (select auth.uid())) with check (user_id = (select auth.uid()));

-- pairings: read your own (never the code); they are made by create_pairing().
grant select on public.pairings to authenticated;
create policy pairings_select_own on public.pairings
  for select to authenticated using (user_id = (select auth.uid()));

-- projects: manage your own, on your own devices only.
grant select, insert, update (name), delete on public.projects to authenticated;
create policy projects_select_own on public.projects
  for select to authenticated using (user_id = (select auth.uid()));
create policy projects_insert_own on public.projects
  for insert to authenticated with check (
    user_id = (select auth.uid())
    and exists (
      select 1 from public.devices d
      where d.id = device_id and d.user_id = (select auth.uid()) and d.revoked_at is null
    )
  );
create policy projects_rename_own on public.projects
  for update to authenticated
  using (user_id = (select auth.uid())) with check (user_id = (select auth.uid()));
create policy projects_delete_own on public.projects
  for delete to authenticated using (user_id = (select auth.uid()));

-- audit_log: read your own; only the relay writes (service_role bypasses RLS).
grant select on public.audit_log to authenticated;
create policy audit_select_own on public.audit_log
  for select to authenticated using (user_id = (select auth.uid()));

-- device_secrets and pairing_secrets: RLS on, no policy, no grant: invisible to clients.

-- ---------------------------------------------------------------------------------------------
-- Functions
-- ---------------------------------------------------------------------------------------------

-- A profile for every new user.
create function public.handle_new_user() returns trigger
language plpgsql security definer set search_path = public, pg_temp as $$
begin
  insert into public.profiles (id) values (new.id) on conflict do nothing;
  return new;
end $$;
revoke all on function public.handle_new_user() from public, anon, authenticated;
create trigger on_auth_user_created after insert on auth.users
  for each row execute function public.handle_new_user();

-- Start pairing a new computer. Returns the one-time code (shown once, as a QR code on a device
-- that is already signed in); only its hash is kept. Codes last five minutes and one use, and a
-- user may have at most five waiting.
create function public.create_pairing(p_device_name text)
returns table (pairing_id uuid, code text, expires_at timestamptz)
language plpgsql security definer set search_path = public, pg_temp as $$
declare
  uid uuid := auth.uid();
  raw text;
  pid uuid;
  exp timestamptz := now() + interval '5 minutes';
begin
  if uid is null then
    raise exception 'sign in first' using errcode = '28000';
  end if;
  if p_device_name is null or char_length(btrim(p_device_name)) not between 1 and 64 then
    raise exception 'a device name of 1 to 64 characters is required' using errcode = '22023';
  end if;
  if (select count(*) from public.pairings
        where user_id = uid and used_at is null and public.pairings.expires_at > now()) >= 5 then
    raise exception 'too many pairings waiting; use or wait out an earlier one' using errcode = '54000';
  end if;
  -- 244 random bits from two version-4 UUIDs (the server's CSPRNG).
  raw := 'rkp_' || replace(gen_random_uuid()::text || gen_random_uuid()::text, '-', '');
  insert into public.pairings (user_id, device_name, expires_at)
    values (uid, btrim(p_device_name), exp) returning id into pid;
  insert into public.pairing_secrets (pairing_id, code_hash)
    values (pid, encode(sha256(convert_to(raw, 'UTF8')), 'hex'));
  return query select pid, raw, exp;
end $$;
revoke all on function public.create_pairing(text) from public, anon;
grant execute on function public.create_pairing(text) to authenticated;

-- Redeem a pairing: the relay passes the sha256 of the code it was given and the sha256 of the
-- device token it just made. Single use, five minutes. Returns the new device's id.
create function public.redeem_pairing(p_code_hash text, p_token_hash text) returns uuid
language plpgsql security definer set search_path = public, pg_temp as $$
declare
  pr public.pairings%rowtype;
  did uuid;
begin
  select p.* into pr
    from public.pairings p
    join public.pairing_secrets s on s.pairing_id = p.id
   where s.code_hash = p_code_hash and p.used_at is null and p.expires_at > now()
   for update of p;
  if not found then
    raise exception 'invalid or expired pairing code' using errcode = '28000';
  end if;
  update public.pairings set used_at = now() where id = pr.id;
  insert into public.devices (user_id, name) values (pr.user_id, pr.device_name) returning id into did;
  insert into public.device_secrets (device_id, token_hash) values (did, p_token_hash);
  return did;
end $$;
revoke all on function public.redeem_pairing(text, text) from public, anon, authenticated;
grant execute on function public.redeem_pairing(text, text) to service_role;

-- The relay's lookup when a computer connects: a live (not revoked) device for a token hash.
create function public.find_device(p_token_hash text)
returns table (id uuid, user_id uuid, name text)
language sql security definer set search_path = public, pg_temp as $$
  select d.id, d.user_id, d.name
    from public.device_secrets s
    join public.devices d on d.id = s.device_id
   where s.token_hash = p_token_hash and d.revoked_at is null
$$;
revoke all on function public.find_device(text) from public, anon, authenticated;
grant execute on function public.find_device(text) to service_role;

-- Revoke one of your computers: its token stops working at once and cannot be brought back.
create function public.revoke_device(p_device_id uuid) returns boolean
language plpgsql security definer set search_path = public, pg_temp as $$
declare
  uid uuid := auth.uid();
  n int;
begin
  if uid is null then
    raise exception 'sign in first' using errcode = '28000';
  end if;
  update public.devices set revoked_at = coalesce(revoked_at, now())
   where id = p_device_id and user_id = uid;
  get diagnostics n = row_count;
  if n = 0 then
    return false;
  end if;
  delete from public.device_secrets where device_id = p_device_id;
  return true;
end $$;
revoke all on function public.revoke_device(uuid) from public, anon;
grant execute on function public.revoke_device(uuid) to authenticated;

-- Housekeeping for the relay: forget pairings that ended more than a day ago.
create function public.purge_pairings() returns bigint
language sql security definer set search_path = public, pg_temp as $$
  with gone as (
    delete from public.pairings
     where expires_at < now() - interval '1 day' or used_at < now() - interval '1 day'
    returning 1
  ) select count(*) from gone
$$;
revoke all on function public.purge_pairings() from public, anon, authenticated;
grant execute on function public.purge_pairings() to service_role;

-- The relay (service_role) reads and writes everything it needs; it bypasses RLS on Supabase.
grant select, insert, update, delete on public.profiles, public.devices, public.device_secrets,
  public.pairings, public.pairing_secrets, public.projects, public.audit_log to service_role;
grant usage on sequence public.audit_log_id_seq to service_role;
