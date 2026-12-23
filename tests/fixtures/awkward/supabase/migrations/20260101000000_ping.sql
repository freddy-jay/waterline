create function public.ping() returns void language plpgsql as $$
begin
  perform net.http_post(url := 'https://api.example.com/functions/v1/ping', body := '{}'::jsonb);
end $$;
