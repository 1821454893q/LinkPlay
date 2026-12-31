mod pair;
mod stream;
use super::*;
use pair::{Identity, Pair};
use rustls::{ServerConnection, StreamOwned};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::IpAddr,
    sync::OnceLock,
};

type Query = HashMap<String, String>;
const HTTP: u16 = 47989;
const HTTPS: u16 = 47984;
const RTSP: u16 = 48010;
static IDENTITY: OnceLock<Identity> = OnceLock::new();

pub(super) fn begin(control: bool) -> Result<Arc<Shared>, String> {
    let ip = adapter_addresses(true)
        .into_iter()
        .filter_map(|s| s.parse::<Ipv4Addr>().ok())
        .find(|ip| matches!(ip.octets(), [100, 64..=127, _, _]))
        .ok_or("未检测到 Tailscale IPv4，请检查 Tailscale 连接")?;
    start(IpAddr::V4(ip), control)
}

fn start(ip: IpAddr, control: bool) -> Result<Arc<Shared>, String> {
    let mut listeners = Vec::new();
    for port in [HTTP, HTTPS, RTSP] {
        let l = TcpListener::bind((ip, port))
            .map_err(|e| format!("Moonlight 无法监听 {ip}:{port}，请关闭其他串流主机。{e}"))?;
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
        listeners.push((port, l));
    }
    let shared = Shared::new(Status {
        phase: "listening".into(),
        message: "正在准备 Moonlight 证书".into(),
        control,
        ..Default::default()
    });
    shared.spawn(move |worker| listen(worker, ip, control, listeners));
    Ok(shared)
}
fn listen(worker: Arc<Shared>,ip:IpAddr,control:bool,listeners:Vec<(u16,TcpListener)>){
    if IDENTITY.get().is_none() {
        match Identity::new() {
            Ok(id) => {let _ = IDENTITY.set(id);}
            Err(e) => {
                worker.update(|s| {
                    s.phase = "idle".into();
                    s.message = format!("Moonlight 证书生成失败 {e}");
                });
                return;
            }
        }
    }
    let mut host=Host{ip,shared:worker.clone(),identity:IDENTITY.get().unwrap(),paired:None,pair:None,launch:None,active:None,control};
    host.ready("请在 Moonlight 手动添加电脑");
    while !worker.stop.load(Ordering::Acquire) {
        if host.active.as_ref().is_some_and(|a|a.worker.is_finished()){host.end();}
        if host.launch.as_ref().is_some_and(|l|l.created.elapsed()>Duration::from_secs(30)){
            host.launch=None;
            host.ready("启动超时，请重新打开 Desktop");
        }
        for (port,l) in &listeners {
            if worker.stop.load(Ordering::Acquire){break;}
            if let Ok((socket,peer))=l.accept(){
                if !matches!(peer.ip(), IpAddr::V4(v) if matches!(v.octets(), [100, 64..=127, _, _]) || (ip.is_loopback() && v.is_loopback())) {continue;}
                let _=host.serve(socket,peer.ip(),*port);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
    host.end();
}

struct Host {
    ip: IpAddr,
    shared: Arc<Shared>,
    identity: &'static Identity,
    control: bool,
    paired: Option<Vec<u8>>,
    pair: Option<Pair>,
    launch: Option<stream::Launch>,
    active: Option<stream::Active>,
}

struct Request {
    verb: String,
    path: String,
    query: Query,
    seq: u32,
    body: String,
}
fn request(r: &mut impl Read) -> io::Result<Request> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let mut data = Vec::new();
    let mut buf = [0; 2048];
    let end = loop {
        let n = r.read(&mut buf)?;
        if n == 0 || data.len() > 16384 {
            return Err(bad());
        }
        data.extend(&buf[..n]);
        if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let mut lines = std::str::from_utf8(&data[..end])
        .map_err(|_| bad())?
        .lines();
    let mut first = lines.next().ok_or_else(bad)?.split_whitespace();
    let verb = first.next().ok_or_else(bad)?.to_owned();
    let target = first.next().ok_or_else(bad)?;
    let (path, q) = target.split_once('?').unwrap_or((target, ""));
    let path = path.to_owned();
    let query = url::form_urlencoded::parse(q.as_bytes())
        .into_owned()
        .collect();
    let (mut seq, mut len) = (0, 0usize);
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("CSeq") {
                seq = v.trim().parse().map_err(|_| bad())?;
            }
            if k.eq_ignore_ascii_case("Content-Length") {
                len = v.trim().parse().map_err(|_| bad())?;
            }
        }
    }
    if len > 32768 {
        return Err(bad());
    }
    let mut body = data.split_off(end);
    let have = body.len().min(len);
    body.resize(len, 0);
    r.read_exact(&mut body[have..])?;
    Ok(Request {
        verb,
        path,
        query,
        seq,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}
fn xml(w: &mut impl Write, code: u16, content: &str) -> io::Result<()> {
    let text = format!(
        r#"<?xml version="1.0" encoding="utf-8"?><root status_code="{code}">{content}</root>"#
    );
    write!(w,"HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",text.len())?;
    w.flush()
}
impl Host {
    fn ready(&self, msg: &str) {
        self.shared.update(|s| {
            s.phase = "listening".into();
            s.message = format!("{msg} · {}", self.ip);
            s.pairing = false;
        });
    }
    fn end(&mut self) {
        self.launch = None;
        if let Some(active) = self.active.take() {
            active.cancel.store(true, Ordering::Release);
            let result = active.worker.join();
            self.ready(match &result {
                Ok(Ok(())) => "已断开，等待 Moonlight 连接",
                Ok(Err(e)) => e,
                Err(_) => "串流异常结束",
            });
        }
    }
    fn serve(&mut self, mut socket: TcpStream, peer: IpAddr, port: u16) -> io::Result<()> {
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.set_write_timeout(Some(Duration::from_secs(2)))?;
        if port == RTSP {
            let Some(launch) = self.launch.as_mut().filter(|l| l.peer == peer) else {
                return Ok(());
            };
            let req = request(&mut socket)?;
            if launch.rtsp(req, &mut socket)? {
                let launch = self.launch.take().unwrap();
                self.active = Some(launch.play(self.shared.clone(), self.control));
            }
            return Ok(());
        }
        if port == HTTPS {
            let conn =
                ServerConnection::new(self.identity.tls.clone()).map_err(io::Error::other)?;
            let mut tls = StreamOwned::new(conn, socket);
            let req = request(&mut tls)?;
            let authorized = self.paired.as_ref().is_some_and(|cert| {
                tls.conn
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .is_some_and(|leaf| leaf.as_ref() == cert)
            });
            self.http(req, peer, authorized, &mut tls)?;
            tls.conn.send_close_notify();
            return tls.flush();
        }
        let req = request(&mut socket)?;
        self.http(req, peer, false, &mut socket)
    }
    fn http(
        &mut self,
        req: Request,
        peer: IpAddr,
        auth: bool,
        w: &mut impl Write,
    ) -> io::Result<()> {
        let q = req.query;
        let content=match req.path.as_str(){
            "/serverinfo"=>{
                let busy=self.active.is_some()||self.launch.is_some();
                format!(concat!("<hostname>LinkPlay</hostname><appversion>7.1.431.-1</appversion><GfeVersion>3.23.0.74</GfeVersion>",
                "<uniqueid>{}</uniqueid><HttpsPort>47984</HttpsPort><ExternalPort>47989</ExternalPort>",
                "<mac>00:00:00:00:00:00</mac><LocalIP>{}</LocalIP><MaxLumaPixelsHEVC>0</MaxLumaPixelsHEVC>",
                "<ServerCodecModeSupport>1</ServerCodecModeSupport><PairStatus>{}</PairStatus><currentgame>{}</currentgame><state>SUNSHINE_SERVER_{}</state>"),
                self.identity.id,self.ip,auth as u8,busy as u8,if busy{"BUSY"}else{"FREE"})
            }
            "/pair" if auth=>"<paired>1</paired>".into(),
            "/pair" if self.paired.is_none()=>{
                match self.pair_request(peer,q){
                    Some(extra)=>format!("<paired>1</paired>{extra}"),
                    None=>"<paired>0</paired>".into(),
                }
            }
            "/unpair" if !auth=>"<paired>0</paired>".into(),
            _ if !auth=>return xml(w,403,"<paired>0</paired>"),
            "/applist"=>"<App><AppTitle>Desktop</AppTitle><ID>1</ID><IsHdrSupported>0</IsHdrSupported></App>".into(),
            "/launch"|"/resume"=>{
                if self.active.is_some(){return xml(w,503,"");}
                let Some(key)=q.get("rikey").and_then(|k|hex::decode(k).ok()).and_then(|v|v.try_into().ok()) else{return xml(w,400,"")};
                match stream::Launch::new(self.ip,peer,key){
                    Ok(l)=>self.launch=Some(l),
                    Err(e)=>{self.ready(&format!("UDP 端口不可用 {e}"));return xml(w,503,"");}
                }
                self.ready("已授权，等待 Moonlight 视频连接");
                format!("<gamesession>1</gamesession><resume>1</resume><sessionUrl0>rtsp://{}:48010</sessionUrl0>",self.ip)
            }
            "/cancel"=>{self.end();"<cancel>1</cancel>".into()}
            _=>return xml(w,404,""),
        };
        xml(w, 200, &content)
    }
    fn pair_request(&mut self, peer: IpAddr, q: Query) -> Option<String> {
        if q.get("phrase").is_some_and(|p| p == "getservercert") {
            let (cert, salt) = (q.get("clientcert")?, q.get("salt")?);
            self.pair = None;
            *self.shared.moon_pin.lock().unwrap() = None;
            self.shared.update(|s| {
                s.pairing = true;
                s.message = format!("来自 {peer} 的配对请求，请输入手机显示的 PIN");
            });
            let start = Instant::now();
            while !self.shared.stop.load(Ordering::Acquire)
                && start.elapsed() < Duration::from_secs(90)
            {
                if let Some(pin) = self.shared.moon_pin.lock().unwrap().take() {
                    self.ready("正在验证 Moonlight 配对，若手机提示失败请重新配对");
                    self.pair = Some(Pair::new(peer, cert, salt, &pin)?);
                    return Some(format!(
                        "<plaincert>{}</plaincert>",
                        hex::encode(&self.identity.pem)
                    ));
                }
                thread::sleep(Duration::from_millis(30));
            }
            self.ready("配对超时，请重试");
            return None;
        }
        let pair = self
            .pair
            .as_mut()
            .filter(|p| p.peer == peer && p.started.elapsed() < Duration::from_secs(30))?;
        let result = pair.step(self.identity, &q, &mut self.paired);
        if result.is_none() || self.paired.is_some() {
            self.pair = None;
            self.ready(if self.paired.is_some() {
                "配对成功，请在手机上选择 Desktop"
            } else {
                "配对失败，请重新配对"
            });
        }
        result
    }
}
#[test]
#[ignore]
fn probe_live(){
    let host=start("127.0.0.1".parse().unwrap(),false).unwrap();
    while host.status.lock().unwrap().message.contains("证书"){thread::sleep(Duration::from_millis(30));}
    let child=std::process::Command::new(std::env::temp_dir().join("LinkPlayFpsRefs/common/probe.exe")).spawn().unwrap();
    let mut child=child;
    let start=Instant::now();
    let mut last=String::new();
    loop{
        let s=host.status.lock().unwrap().clone();
        if s.message!=last{println!("host {}",s.message);last=s.message;}
        if s.pairing{*host.moon_pin.lock().unwrap()=Some("0137".into());}
        if let Some(exit)=child.try_wait().unwrap(){host.close();assert!(exit.success(),"{exit}");break;}
        if start.elapsed()>Duration::from_secs(28){let _=child.kill();host.close();panic!("timeout");}
        thread::sleep(Duration::from_millis(20));
    }
}
