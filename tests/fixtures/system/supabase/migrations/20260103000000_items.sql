-- Three overloads of one function: which one runs depends on the argument names a call passes.
create function public.save_item(p_id uuid, p_value int, p_day date) returns void language sql as $$
  update public.profiles set bio = p_value::text where id = p_id
$$;
create function public.save_item(p_id uuid, p_value int) returns void language sql as $$
  update public.profiles set bio = p_value::text where id = p_id
$$;
create function public.save_item(p_id uuid, p_value int default 0, p_tag text default null, p_flag boolean default false) returns void language sql as $$
  update public.profiles set bio = p_tag where id = p_id
$$;
