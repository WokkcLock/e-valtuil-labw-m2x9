(line: Message): Message | void => {
  const body = line.json_content?.fields?.body;
  if (body && typeof body === 'string') {
    try {
      const parse_json = JSON.parse(body);
      line.json_content.fields.body = parse_json; // 字符串变对象
      line.json_content.body_json.body = parse_json?.body;
      line.json_content.msg.body = parse_json?.messages;
    } catch (e) { }
  }
  return line;
}
