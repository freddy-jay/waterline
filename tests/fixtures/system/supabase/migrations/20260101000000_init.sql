create table public.profiles (
  id uuid primary key,
  display_name text not null
);
alter table public.profiles enable row level security;
create policy "profiles_read" on public.profiles for select to authenticated using (id = auth.uid());

create table public.strava_connections (
  user_id uuid primary key references public.profiles (id) on delete cascade,
  athlete_id bigint not null
);

create function public.touch_connection() returns trigger language plpgsql as $$
begin
  new.athlete_id := coalesce(new.athlete_id, 0);
  return new;
end $$;
create trigger strava_touch before insert on public.strava_connections for each row execute function public.touch_connection();

-- Forget one lifter's Strava link.
create function public.strava_forget(p_user uuid) returns void
language plpgsql security definer set search_path = '' as $$
begin
  delete from public.strava_connections where user_id = p_user;
end $$;

create function public.strava_forget_athlete(p_athlete bigint) returns int
language plpgsql security definer set search_path = '' as $$
declare v_user uuid; v_n int := 0;
begin
  for v_user in select user_id from public.strava_connections where athlete_id = p_athlete loop
    perform public.strava_forget(v_user);
    v_n := v_n + 1;
  end loop;
  return v_n;
end $$;
grant execute on function public.strava_forget_athlete(bigint) to service_role;

create function public.strava_status() returns boolean language sql stable as $$
  select false
$$;

create function public.purge_strava() returns void language sql as $$
  delete from public.strava_connections where athlete_id = 0
$$;
do $$ begin
  perform cron.schedule('purge-strava', '17 3 * * *', 'select public.purge_strava()');
end $$;

create function public.notify_push() returns void language plpgsql as $$
declare v_url text;
begin
  select decrypted_secret into v_url from vault.decrypted_secrets where name = 'push_function_url';
  perform net.http_post(url := v_url, body := '{}'::jsonb);
end $$;

create function public.rebuild(p_table text) returns void language plpgsql as $$
begin
  execute format('delete from %I', p_table);
end $$;
