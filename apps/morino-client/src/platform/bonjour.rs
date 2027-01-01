//! Native Bonjour / DNS-SD browsing on Apple platforms (`<dns_sd.h>`), with
//! pure-Rust RFC 6762/6763 [`morino_transport::mdns::MdnsBrowser`] fallback on
//! non-Apple targets.
//!
//! Kept strictly under `src/platform/` so Apple C FFI never leaks into shared
//! client layers.
use std::sync::mpsc;

use morino_transport::mdns::{MdnsBrowser, MdnsPeerEvent, MdnsServiceRecord};

/// Local network permission state surfaced cleanly to the Add Host dialog.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoveryPermissionState {
    Waiting,
    Granted,
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
    Denied,
}

/// Incremental discovery event emitted by [`BonjourBrowser`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BonjourEvent {
    Permission(DiscoveryPermissionState),
    Upserted(MdnsServiceRecord),
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
    Removed {
        instance_name: String,
    },
}

/// Continuous `_morino._tcp.` browser scoped to the Add Host dialog or pin lookup.
pub struct BonjourBrowser {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    _apple: Option<apple::AppleBrowser>,
    _fallback: Option<MdnsBrowser>,
}

impl BonjourBrowser {
    /// Start browsing `_morino._tcp.` continuously and return a receiver of incremental events.
    pub fn start() -> (Self, mpsc::Receiver<BonjourEvent>) {
        let (tx, rx) = mpsc::channel();
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            match apple::AppleBrowser::start(tx.clone()) {
                Ok(apple) => {
                    return (
                        Self {
                            _apple: Some(apple),
                            _fallback: None,
                        },
                        rx,
                    );
                }
                Err(apple::StartError::PolicyDenied) => {
                    let _ = tx.send(BonjourEvent::Permission(DiscoveryPermissionState::Denied));
                    return (
                        Self {
                            _apple: None,
                            _fallback: None,
                        },
                        rx,
                    );
                }
                Err(apple::StartError::Unavailable(error)) => {
                    eprintln!("morino-client Bonjour browse unavailable: {error}; falling back");
                }
            }
        }
        let fallback = match MdnsBrowser::start() {
            Ok((browser, mdns_rx)) => {
                let _ = tx.send(BonjourEvent::Permission(DiscoveryPermissionState::Granted));
                std::thread::Builder::new()
                    .name("morino-mdns-bridge".into())
                    .spawn(move || {
                        while let Ok(event) = mdns_rx.recv() {
                            let MdnsPeerEvent::Upserted(rec) = event;
                            if tx.send(BonjourEvent::Upserted(rec)).is_err() {
                                break;
                            }
                        }
                    })
                    .ok();
                Some(browser)
            }
            Err(error) => {
                eprintln!("morino-client fallback mDNS browser failed: {error}");
                #[cfg(not(any(target_os = "macos", target_os = "ios")))]
                {
                    let _ = tx.send(BonjourEvent::Permission(DiscoveryPermissionState::Granted));
                }
                None
            }
        };
        (
            Self {
                #[cfg(any(target_os = "macos", target_os = "ios"))]
                _apple: None,
                _fallback: fallback,
            },
            rx,
        )
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod apple {
    use std::{
        collections::HashMap,
        ffi::{CStr, CString, c_char, c_void},
        net::Ipv4Addr,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
            mpsc::Sender,
        },
        thread,
        time::Duration,
    };

    use morino_transport::mdns::MdnsServiceRecord;

    use super::{BonjourEvent, DiscoveryPermissionState};

    const K_DNS_SERVICE_ERR_NO_ERROR: i32 = 0;
    const K_DNS_SERVICE_ERR_POLICY_DENIED: i32 = -65570;
    const K_DNS_SERVICE_FLAGS_ADD: u32 = 0x2;
    const K_DNS_SERVICE_PROTOCOL_IPV4: u32 = 0x1;

    type DnsServiceRef = *mut c_void;

    type DnsServiceBrowseReply = Option<
        unsafe extern "C" fn(
            sd_ref: DnsServiceRef,
            flags: u32,
            interface_index: u32,
            error_code: i32,
            service_name: *const c_char,
            regtype: *const c_char,
            reply_domain: *const c_char,
            context: *mut c_void,
        ),
    >;

    type DnsServiceResolveReply = Option<
        unsafe extern "C" fn(
            sd_ref: DnsServiceRef,
            flags: u32,
            interface_index: u32,
            error_code: i32,
            fullname: *const c_char,
            hosttarget: *const c_char,
            port: u16,
            txt_len: u16,
            txt_record: *const u8,
            context: *mut c_void,
        ),
    >;

    type DnsServiceGetAddrInfoReply = Option<
        unsafe extern "C" fn(
            sd_ref: DnsServiceRef,
            flags: u32,
            interface_index: u32,
            error_code: i32,
            hostname: *const c_char,
            address: *const libc::sockaddr,
            ttl: u32,
            context: *mut c_void,
        ),
    >;

    unsafe extern "C" {
        fn DNSServiceBrowse(
            sd_ref: *mut DnsServiceRef,
            flags: u32,
            interface_index: u32,
            regtype: *const c_char,
            domain: *const c_char,
            callback: DnsServiceBrowseReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceResolve(
            sd_ref: *mut DnsServiceRef,
            flags: u32,
            interface_index: u32,
            name: *const c_char,
            regtype: *const c_char,
            domain: *const c_char,
            callback: DnsServiceResolveReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceGetAddrInfo(
            sd_ref: *mut DnsServiceRef,
            flags: u32,
            interface_index: u32,
            protocol: u32,
            hostname: *const c_char,
            callback: DnsServiceGetAddrInfoReply,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefSockFD(sd_ref: DnsServiceRef) -> i32;
        fn DNSServiceProcessResult(sd_ref: DnsServiceRef) -> i32;
        fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
    }

    pub(super) enum StartError {
        PolicyDenied,
        Unavailable(String),
    }

    pub(super) struct AppleBrowser {
        stop: Arc<AtomicBool>,
        join: Option<thread::JoinHandle<()>>,
    }

    struct BrowseContext {
        tx: Sender<BonjourEvent>,
        pending_resolves: Mutex<HashMap<String, (u32, String, String)>>,
        granted_sent: AtomicBool,
    }

    struct ResolveState {
        instance_name: String,
        interface_index: u32,
        record: Option<MdnsServiceRecord>,
        hosttarget: Option<String>,
    }

    struct AddrState {
        record: MdnsServiceRecord,
        tx: Sender<BonjourEvent>,
    }

    impl AppleBrowser {
        pub(super) fn start(tx: Sender<BonjourEvent>) -> Result<Self, StartError> {
            let regtype =
                CString::new("_morino._tcp").map_err(|e| StartError::Unavailable(e.to_string()))?;
            let ctx = Box::new(BrowseContext {
                tx: tx.clone(),
                pending_resolves: Mutex::new(HashMap::new()),
                granted_sent: AtomicBool::new(false),
            });
            let ctx_ptr = Box::into_raw(ctx);
            let mut sd_ref: DnsServiceRef = std::ptr::null_mut();
            // SAFETY: regtype is valid NUL-terminated C string; ctx_ptr remains alive until after
            // DNSServiceRefDeallocate in the worker thread.
            let err = unsafe {
                DNSServiceBrowse(
                    &mut sd_ref,
                    0,
                    0,
                    regtype.as_ptr(),
                    std::ptr::null(),
                    Some(browse_callback),
                    ctx_ptr.cast(),
                )
            };
            if err == K_DNS_SERVICE_ERR_POLICY_DENIED {
                // SAFETY: DNSServiceBrowse failed; reclaim ctx_ptr.
                unsafe { drop(Box::from_raw(ctx_ptr)) };
                return Err(StartError::PolicyDenied);
            }
            if err != K_DNS_SERVICE_ERR_NO_ERROR || sd_ref.is_null() {
                // SAFETY: DNSServiceBrowse failed; reclaim ctx_ptr.
                unsafe { drop(Box::from_raw(ctx_ptr)) };
                return Err(StartError::Unavailable(format!(
                    "DNSServiceBrowse error {err}"
                )));
            }
            let _ = tx.send(BonjourEvent::Permission(DiscoveryPermissionState::Waiting));
            let stop = Arc::new(AtomicBool::new(false));
            let stop_worker = stop.clone();
            let sd_usize = sd_ref as usize;
            let ctx_usize = ctx_ptr as usize;
            let join = thread::Builder::new()
                .name("morino-bonjour-browse".into())
                .spawn(move || {
                    let sd_ref = sd_usize as DnsServiceRef;
                    let ctx_ptr = ctx_usize as *mut BrowseContext;
                    // SAFETY: sd_ref and ctx_ptr are owned exclusively by this worker thread.
                    let fd = unsafe { DNSServiceRefSockFD(sd_ref) };
                    while !stop_worker.load(Ordering::Acquire) {
                        if fd >= 0 && wait_fd_readable(fd, Duration::from_millis(150)) {
                            // SAFETY: fd reported readable on this live sd_ref.
                            let rc = unsafe { DNSServiceProcessResult(sd_ref) };
                            if rc == K_DNS_SERVICE_ERR_POLICY_DENIED {
                                // SAFETY: ctx_ptr valid until after loop.
                                let _ = unsafe { &*ctx_ptr }.tx.send(BonjourEvent::Permission(
                                    DiscoveryPermissionState::Denied,
                                ));
                                break;
                            }
                            if rc != K_DNS_SERVICE_ERR_NO_ERROR {
                                break;
                            }
                        } else if fd < 0 {
                            thread::sleep(Duration::from_millis(150));
                        }
                        // Drain newly discovered services and resolve them on short-lived threads.
                        let batch: Vec<(String, u32, String, String)> = {
                            // SAFETY: ctx_ptr valid until after loop.
                            let ctx = unsafe { &*ctx_ptr };
                            let Ok(mut map) = ctx.pending_resolves.lock() else {
                                break;
                            };
                            map.drain()
                                .map(|(name, (iface, reg, dom))| (name, iface, reg, dom))
                                .collect()
                        };
                        for (name, iface, reg, dom) in batch {
                            // SAFETY: ctx_ptr valid for reading tx clone.
                            let tx_clone = unsafe { &*ctx_ptr }.tx.clone();
                            let stop_resolve = stop_worker.clone();
                            let _ = thread::Builder::new()
                                .name("morino-bonjour-resolve".into())
                                .spawn(move || {
                                    resolve_once(name, iface, reg, dom, tx_clone, stop_resolve);
                                });
                        }
                    }
                    // SAFETY: deallocate sd_ref before freeing ctx_ptr so no callback fires later.
                    unsafe {
                        DNSServiceRefDeallocate(sd_ref);
                        drop(Box::from_raw(ctx_ptr));
                    }
                })
                .ok();
            Ok(Self { stop, join })
        }
    }

    impl Drop for AppleBrowser {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn wait_fd_readable(fd: i32, timeout: Duration) -> bool {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: pfd points to a single valid stack-allocated pollfd.
        let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
        rc > 0 && (pfd.revents & libc::POLLIN) != 0
    }

    unsafe extern "C" fn browse_callback(
        _sd_ref: DnsServiceRef,
        flags: u32,
        interface_index: u32,
        error_code: i32,
        service_name: *const c_char,
        regtype: *const c_char,
        reply_domain: *const c_char,
        context: *mut c_void,
    ) {
        if context.is_null() {
            return;
        }
        // SAFETY: context was created from Box<BrowseContext> in start().
        let ctx = unsafe { &*(context as *const BrowseContext) };
        if error_code == K_DNS_SERVICE_ERR_POLICY_DENIED {
            let _ = ctx
                .tx
                .send(BonjourEvent::Permission(DiscoveryPermissionState::Denied));
            return;
        }
        if error_code != K_DNS_SERVICE_ERR_NO_ERROR || service_name.is_null() {
            return;
        }
        if !ctx.granted_sent.swap(true, Ordering::AcqRel) {
            let _ = ctx
                .tx
                .send(BonjourEvent::Permission(DiscoveryPermissionState::Granted));
        }
        // SAFETY: pointers validated non-null and provided by libSystem as NUL-terminated C strings.
        let name = unsafe { CStr::from_ptr(service_name) }
            .to_string_lossy()
            .into_owned();
        if (flags & K_DNS_SERVICE_FLAGS_ADD) == 0 {
            let _ = ctx.tx.send(BonjourEvent::Removed {
                instance_name: name,
            });
            return;
        }
        let reg = if regtype.is_null() {
            "_morino._tcp".to_owned()
        } else {
            unsafe { CStr::from_ptr(regtype) }
                .to_string_lossy()
                .into_owned()
        };
        let dom = if reply_domain.is_null() {
            "local.".to_owned()
        } else {
            unsafe { CStr::from_ptr(reply_domain) }
                .to_string_lossy()
                .into_owned()
        };
        if let Ok(mut map) = ctx.pending_resolves.lock() {
            map.insert(name, (interface_index, reg, dom));
        }
    }

    fn resolve_once(
        instance_name: String,
        interface_index: u32,
        regtype: String,
        domain: String,
        tx: Sender<BonjourEvent>,
        stop: Arc<AtomicBool>,
    ) {
        let Ok(c_name) = CString::new(instance_name.as_str()) else {
            return;
        };
        let Ok(c_reg) = CString::new(regtype.as_str()) else {
            return;
        };
        let Ok(c_dom) = CString::new(domain.as_str()) else {
            return;
        };
        let mut state = ResolveState {
            instance_name: instance_name.clone(),
            interface_index,
            record: None,
            hosttarget: None,
        };
        let mut sd_ref: DnsServiceRef = std::ptr::null_mut();
        // SAFETY: CStrings and state remain valid until DNSServiceRefDeallocate before return.
        let err = unsafe {
            DNSServiceResolve(
                &mut sd_ref,
                0,
                interface_index,
                c_name.as_ptr(),
                c_reg.as_ptr(),
                c_dom.as_ptr(),
                Some(resolve_callback),
                (&mut state as *mut ResolveState).cast(),
            )
        };
        if err != K_DNS_SERVICE_ERR_NO_ERROR || sd_ref.is_null() {
            return;
        }
        // SAFETY: sd_ref valid until deallocate below.
        let fd = unsafe { DNSServiceRefSockFD(sd_ref) };
        for _ in 0..8 {
            if stop.load(Ordering::Acquire) || state.record.is_some() {
                break;
            }
            if fd >= 0 && wait_fd_readable(fd, Duration::from_millis(120)) {
                let _ = unsafe { DNSServiceProcessResult(sd_ref) };
            }
        }
        unsafe { DNSServiceRefDeallocate(sd_ref) };

        if let (Some(mut record), Some(hosttarget)) = (state.record, state.hosttarget)
            && !stop.load(Ordering::Acquire)
        {
            resolve_ipv4(interface_index, &hosttarget, &mut record, &tx, &stop);
            if !record.ipv4_addrs.is_empty() && !record.pin.is_empty() {
                let _ = tx.send(BonjourEvent::Upserted(record));
            }
        }
    }

    unsafe extern "C" fn resolve_callback(
        _sd_ref: DnsServiceRef,
        _flags: u32,
        interface_index: u32,
        error_code: i32,
        _fullname: *const c_char,
        hosttarget: *const c_char,
        port_be: u16,
        txt_len: u16,
        txt_record: *const u8,
        context: *mut c_void,
    ) {
        if error_code != K_DNS_SERVICE_ERR_NO_ERROR || context.is_null() || hosttarget.is_null() {
            return;
        }
        // SAFETY: context points to ResolveState on resolve_once stack.
        let state = unsafe { &mut *(context as *mut ResolveState) };
        let host = unsafe { CStr::from_ptr(hosttarget) }
            .to_string_lossy()
            .into_owned();
        let port = u16::from_be(port_be);
        let txt_slice = if txt_record.is_null() || txt_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(txt_record, txt_len as usize) }
        };
        let (pin, name, pairing_active, backend_id_short) = parse_txt(txt_slice);
        state.interface_index = interface_index;
        state.hosttarget = Some(host.clone());
        state.record = Some(MdnsServiceRecord {
            instance_name: state.instance_name.clone(),
            host_name: name.unwrap_or_else(|| state.instance_name.clone()),
            port,
            pin,
            pairing_active,
            backend_id_short,
            ipv4_addrs: Vec::new(),
        });
    }

    fn resolve_ipv4(
        interface_index: u32,
        hosttarget: &str,
        record: &mut MdnsServiceRecord,
        tx: &Sender<BonjourEvent>,
        stop: &Arc<AtomicBool>,
    ) {
        let Ok(c_host) = CString::new(hosttarget) else {
            return;
        };
        let mut state = AddrState {
            record: record.clone(),
            tx: tx.clone(),
        };
        let mut sd_ref: DnsServiceRef = std::ptr::null_mut();
        // SAFETY: CString and state live on stack until DNSServiceRefDeallocate before return.
        let err = unsafe {
            DNSServiceGetAddrInfo(
                &mut sd_ref,
                0,
                interface_index,
                K_DNS_SERVICE_PROTOCOL_IPV4,
                c_host.as_ptr(),
                Some(addr_callback),
                (&mut state as *mut AddrState).cast(),
            )
        };
        if err != K_DNS_SERVICE_ERR_NO_ERROR || sd_ref.is_null() {
            return;
        }
        let fd = unsafe { DNSServiceRefSockFD(sd_ref) };
        for _ in 0..6 {
            if stop.load(Ordering::Acquire) || !state.record.ipv4_addrs.is_empty() {
                break;
            }
            if fd >= 0 && wait_fd_readable(fd, Duration::from_millis(120)) {
                let _ = unsafe { DNSServiceProcessResult(sd_ref) };
            }
        }
        unsafe { DNSServiceRefDeallocate(sd_ref) };
        record.ipv4_addrs = state.record.ipv4_addrs;
    }

    unsafe extern "C" fn addr_callback(
        _sd_ref: DnsServiceRef,
        flags: u32,
        _interface_index: u32,
        error_code: i32,
        _hostname: *const c_char,
        address: *const libc::sockaddr,
        _ttl: u32,
        context: *mut c_void,
    ) {
        if error_code != K_DNS_SERVICE_ERR_NO_ERROR
            || context.is_null()
            || address.is_null()
            || (flags & K_DNS_SERVICE_FLAGS_ADD) == 0
        {
            return;
        }
        // SAFETY: context points to AddrState; check sa_family before casting sockaddr_in.
        let state = unsafe { &mut *(context as *mut AddrState) };
        let family = unsafe { (*address).sa_family } as i32;
        if family == libc::AF_INET {
            let sin = unsafe { &*(address as *const libc::sockaddr_in) };
            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            if !ip.is_unspecified() && !state.record.ipv4_addrs.contains(&ip) {
                state.record.ipv4_addrs.push(ip);
            }
        }
        let _ = &state.tx;
    }

    fn parse_txt(raw: &[u8]) -> (String, Option<String>, bool, Option<String>) {
        let mut pin = String::new();
        let mut name = None;
        let mut pairing_active = false;
        let mut backend_id_short = None;
        let mut idx = 0;
        while idx < raw.len() {
            let len = raw[idx] as usize;
            idx += 1;
            if idx + len > raw.len() {
                break;
            }
            if let Ok(entry) = std::str::from_utf8(&raw[idx..idx + len])
                && let Some((k, v)) = entry.split_once('=')
            {
                match k {
                    "pin" => pin = v.to_owned(),
                    "name" => name = Some(v.to_owned()),
                    "pairing" => pairing_active = v == "1",
                    "backend" => {
                        if !v.is_empty() {
                            backend_id_short = Some(v.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            idx += len;
        }
        (pin, name, pairing_active, backend_id_short)
    }
}
