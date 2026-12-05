-- Audit retention: the relay forgets audit rows older than a number of days, once a day.
-- Only the relay (service_role) can run it, and never with fewer than seven days, so a typo or a
-- bad setting cannot wipe the log a person would need after an incident.
create function public.purge_audit(p_days integer) returns bigint
language plpgsql security definer set search_path = public, pg_temp as $$
declare
  n bigint;
begin
  if p_days is null or p_days < 7 then
    raise exception 'audit rows are kept at least 7 days' using errcode = '22023';
  end if;
  with gone as (
    delete from public.audit_log where ts < now() - make_interval(days => p_days) returning 1
  ) select count(*) into n from gone;
  return n;
end $$;
revoke all on function public.purge_audit(integer) from public, anon, authenticated;
grant execute on function public.purge_audit(integer) to service_role;
