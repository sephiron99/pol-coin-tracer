//! GUI 본체 — ledger/tracker 탭에서 옵션을 입력받아 CLI 인자로 변환해 실행하고,
//! 표준출력+표준에러를 출력 영역(textarea)에 표시한다.
//! 모든 입력칸은 히스토리 콤보박스(최근 10개, ↓키로 드롭다운)이며
//! 히스토리는 %APPDATA%\pol-coin-analyzer\history.tsv에 저장 (API 키는 세션 내에서만)

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;

use winsafe::{self as w, co, gui, prelude::*};

/// 멀티라인 Edit의 표시 한도 — 초과분은 잘라내고 안내를 붙인다
const OUTPUT_LIMIT: usize = 100_000;

/// 입력칸당 히스토리 보관 개수
const MAX_HISTORY: usize = 10;

pub fn run() {
    if let Err(e) = MainWindow::create_and_run() {
        let _ = w::HWND::NULL.MessageBox(
            &format!("오류: {e}"),
            "pol-coin-analyzer",
            co::MB::ICONERROR,
        );
    }
}

/// GUI 실행파일과 같은 디렉터리에서 실행파일을 찾고, 없으면 이름만(PATH 탐색)
fn default_exe(name: &str) -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(format!("{name}.exe"))))
        .filter(|p| p.exists())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| format!("{name}.exe"))
}

// 파일 열기 대화상자는 comdlg32의 GetOpenFileNameW를 직접 선언해 쓴다.
// winsafe 0.0.28의 COM(IFileOpenDialog)은 vtable을 Rust ABI `fn` 포인터로 선언해서
// 32비트 타겟(stdcall)에서는 첫 vtable 호출부터 스택이 깨져 즉사(0xC0000005)한다.
#[repr(C)]
struct OPENFILENAMEW {
    l_struct_size: u32,
    hwnd_owner: *mut std::ffi::c_void,
    h_instance: *mut std::ffi::c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *const std::ffi::c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut std::ffi::c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[link(name = "comdlg32")]
unsafe extern "system" {
    fn GetOpenFileNameW(ofn: *mut OPENFILENAMEW) -> i32;
    fn CommDlgExtendedError() -> u32;
}

const OFN_HIDEREADONLY: u32 = 0x0000_0004;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008; // 대화상자가 앱 CWD를 바꾸지 않게 (상대경로 실행 보호)
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;

/// 파일 선택 대화상자를 띄워 선택한 경로를 반환 (취소하면 None)
fn open_file_dialog(
    hwnd_owner: &w::HWND,
    title: &str,
    filter: &[(&str, &str)],
) -> w::AnyResult<Option<String>> {
    let mut filter_buf: Vec<u16> = Vec::new();
    for (desc, pattern) in filter {
        filter_buf.extend(desc.encode_utf16());
        filter_buf.push(0);
        filter_buf.extend(pattern.encode_utf16());
        filter_buf.push(0);
    }
    filter_buf.push(0); // 필터 목록은 이중 NUL로 종료
    let title_buf: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let mut file_buf = vec![0u16; 4096];

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.l_struct_size = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwnd_owner = hwnd_owner.ptr();
    ofn.lpstr_filter = filter_buf.as_ptr();
    ofn.n_filter_index = 1;
    ofn.lpstr_file = file_buf.as_mut_ptr();
    ofn.n_max_file = file_buf.len() as u32;
    ofn.lpstr_title = title_buf.as_ptr();
    ofn.flags = OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;

    if unsafe { GetOpenFileNameW(&mut ofn) } != 0 {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        Ok(Some(String::from_utf16_lossy(&file_buf[..len])))
    } else {
        match unsafe { CommDlgExtendedError() } {
            0 => Ok(None), // 사용자가 취소
            e => Err(format!("파일 대화상자 오류 (CommDlgExtendedError=0x{e:X})").into()),
        }
    }
}

/// 파일 선택 대화상자를 띄워 선택한 .exe 경로를 대상 입력칸에 넣는다 (취소하면 그대로)
fn browse_exe(wnd: &gui::WindowMain, target: &HistField) -> w::AnyResult<()> {
    let picked = open_file_dialog(
        wnd.hwnd(),
        "실행파일 선택",
        &[("실행파일 (*.exe)", "*.exe"), ("모든 파일 (*.*)", "*.*")],
    )?;
    if let Some(path) = picked {
        target.set_text(&path);
    }
    Ok(())
}

// ── 입력 히스토리 ──────────────────────────────────────────────────────────

/// 필드별 입력 히스토리 (최신 우선, 필드당 최대 [`MAX_HISTORY`]개)
struct History {
    map: HashMap<String, Vec<String>>,
    path: PathBuf,
}

impl History {
    /// %APPDATA%\pol-coin-analyzer\history.tsv에서 로드 (없거나 못 읽으면 빈 히스토리)
    fn load() -> Self {
        let path = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("pol-coin-analyzer")
            .join("history.tsv");
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                if let Some((id, value)) = line.split_once('\t') {
                    if !value.is_empty() {
                        let list = map.entry(id.to_owned()).or_default();
                        if list.len() < MAX_HISTORY && !list.iter().any(|v| v == value) {
                            list.push(value.to_owned());
                        }
                    }
                }
            }
        }
        Self { map, path }
    }

    fn get(&self, id: &str) -> &[String] {
        self.map.get(id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// 값을 맨 앞으로 (중복은 끌어올림, 상한 유지). 빈 값은 무시
    fn push(&mut self, id: &str, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        let list = self.map.entry(id.to_owned()).or_default();
        list.retain(|v| v != value);
        list.insert(0, value.to_owned());
        list.truncate(MAX_HISTORY);
    }

    /// 파일로 저장. API 키 필드(`*_api`)는 평문 저장을 피하려고 제외 — 세션 내 히스토리만
    fn save(&self) {
        let mut text = String::new();
        for (id, list) in &self.map {
            if id.ends_with("_api") {
                continue;
            }
            for v in list {
                text.push_str(id);
                text.push('\t');
                text.push_str(v);
                text.push('\n');
            }
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.path, text);
    }
}

// ── ↓키로 히스토리 드롭다운 열기 — 콤보 내부 Edit 서브클래스 ──────────────

#[repr(C)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct COMBOBOXINFO {
    cb_size: u32,
    rc_item: RECT,
    rc_button: RECT,
    state_button: u32,
    hwnd_combo: *mut std::ffi::c_void,
    hwnd_item: *mut std::ffi::c_void,
    hwnd_list: *mut std::ffi::c_void,
}

type SubclassProc = unsafe extern "system" fn(
    hwnd: *mut std::ffi::c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    ref_data: usize,
) -> isize;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetComboBoxInfo(combo: *mut std::ffi::c_void, info: *mut COMBOBOXINFO) -> i32;
    fn SendMessageW(hwnd: *mut std::ffi::c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(hwnd: *mut std::ffi::c_void, pfn: SubclassProc, id: usize, ref_data: usize) -> i32;
    fn DefSubclassProc(hwnd: *mut std::ffi::c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

const WM_KEYDOWN: u32 = 0x0100;
const VK_DOWN: usize = 0x28;
const CB_SHOWDROPDOWN: u32 = 0x014F;
const CB_GETDROPPEDSTATE: u32 = 0x0157;

/// 콤보 내부 Edit의 서브클래스 프로시저: 목록이 닫혀 있을 때 ↓키면 드롭다운을 연다
unsafe extern "system" fn history_edit_proc(
    hwnd: *mut std::ffi::c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    combo: usize,
) -> isize {
    if msg == WM_KEYDOWN && wparam == VK_DOWN {
        let combo = combo as *mut std::ffi::c_void;
        if unsafe { SendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0) } == 0 {
            unsafe { SendMessageW(combo, CB_SHOWDROPDOWN, 1, 0) };
            return 0;
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// 콤보 초기화 (컨트롤 생성 후에만 유효): 드롭다운 리스트 높이 부여 + ↓키 서브클래스 부착.
/// winsafe는 콤보를 높이 0으로 생성하는데, 클래식 콤보는 생성 높이가 곧 펼친 전체
/// 높이라 그대로 두면 목록이 열려도 보이지 않는다 → 창 높이를 늘려 리스트 공간 확보
fn attach_down_open(cb: &gui::ComboBox) {
    let hwnd = cb.hwnd();
    if let Ok(rc) = hwnd.GetWindowRect() {
        let _ = hwnd.SetWindowPos(
            w::HwndPlace::None,
            w::POINT::default(),
            w::SIZE::with(rc.right - rc.left, gui::dpi_y(200)),
            co::SWP::NOMOVE | co::SWP::NOZORDER | co::SWP::NOACTIVATE,
        );
    }
    let combo_ptr = hwnd.ptr();
    let mut info: COMBOBOXINFO = unsafe { std::mem::zeroed() };
    info.cb_size = std::mem::size_of::<COMBOBOXINFO>() as u32;
    if unsafe { GetComboBoxInfo(combo_ptr, &mut info) } != 0 && !info.hwnd_item.is_null() {
        unsafe { SetWindowSubclass(info.hwnd_item, history_edit_proc, 1, combo_ptr as usize) };
    }
}

// ── 히스토리 입력칸 ────────────────────────────────────────────────────────

/// 히스토리 드롭다운이 달린 입력칸 (편집 가능 콤보박스)
#[derive(Clone)]
struct HistField {
    cb: gui::ComboBox,
    id: &'static str,
}

impl HistField {
    fn text(&self) -> String {
        self.cb.hwnd().GetWindowText().unwrap_or_default()
    }

    fn set_text(&self, s: &str) {
        let _ = self.cb.hwnd().SetWindowText(s);
    }

    /// 드롭다운 목록을 히스토리로 다시 채운다 (편집 중 텍스트는 유지)
    fn reload(&self, hist: &History) {
        let cur = self.text();
        self.cb.items().delete_all();
        let _ = self.cb.items().add(hist.get(self.id));
        self.set_text(&cur);
    }
}

/// 히스토리 입력칸 생성. `default`가 있으면 최신 히스토리(없으면 기본값)를 미리 채운다
fn hist_combo(
    parent: &(impl GuiParent + 'static),
    hist: &History,
    id: &'static str,
    default: &str,
    x: i32,
    y: i32,
    width: i32,
) -> HistField {
    let mut items: Vec<String> = hist.get(id).to_vec();
    if !default.is_empty() && !items.iter().any(|v| v == default) {
        items.push(default.to_owned());
    }
    let selected = if default.is_empty() { None } else { Some(0) };
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let cb = gui::ComboBox::new(
        parent,
        gui::ComboBoxOpts {
            position: gui::dpi(x, y),
            width: gui::dpi_x(width),
            control_style: co::CBS::DROPDOWN | co::CBS::AUTOHSCROLL,
            items: &refs,
            selected_item: selected,
            ..Default::default()
        },
    );
    HistField { cb, id }
}

// ── 실행 ──────────────────────────────────────────────────────────────────

/// 값이 비어 있지 않으면 "--flag 값"을 인자 목록에 추가
fn push_opt(args: &mut Vec<String>, flag: &str, value: &str) {
    let v = value.trim();
    if !v.is_empty() {
        args.push(flag.to_owned());
        args.push(v.to_owned());
    }
}

/// 실행파일을 돌리고 stdout+stderr를 Edit 컨트롤용 CRLF 텍스트로 합침
fn run_command(exe: &str, args: &[String]) -> String {
    let mut cmd = Command::new(exe.trim());
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW — 콘솔창 생성 억제
    }

    let header = format!("> {} {}\r\n\r\n", exe.trim(), args.join(" "));
    let body = match cmd.output() {
        Ok(out) => {
            let mut s = String::new();
            s.push_str(&String::from_utf8_lossy(&out.stdout));
            if !out.stderr.is_empty() {
                s.push_str("\n--- 경고/오류 ---\n");
                s.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            if !out.status.success() {
                s.push_str(&format!("\n(종료 코드: {})", out.status));
            }
            s
        }
        Err(e) => format!("실행 실패: {e}\n실행파일 경로를 확인하세요."),
    };
    let mut text = header + &body.replace('\n', "\r\n");
    if text.len() > OUTPUT_LIMIT {
        let mut cut = OUTPUT_LIMIT;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\r\n… (출력이 길어 잘렸습니다)");
    }
    text
}

/// 워커 스레드에서 실행하고 완료되면 UI 스레드에서 출력 Edit·버튼을 갱신
fn spawn_run(page: &gui::TabPage, btn: &gui::Button, out: &gui::Edit, exe: String, args: Vec<String>) {
    let _ = out.set_text("실행 중…");
    btn.hwnd().EnableWindow(false);

    let (page2, btn2, out2) = (page.clone(), btn.clone(), out.clone());
    page.spawn_thread(move || {
        let text = run_command(&exe, &args);
        let (btn3, out3) = (btn2.clone(), out2.clone());
        page2.run_ui_thread(move || {
            let _ = out3.set_text(&text);
            btn3.hwnd().EnableWindow(true);
            Ok(())
        });
        Ok(())
    });
}

fn label(parent: &(impl GuiParent + 'static), text: &str, x: i32, y: i32) -> gui::Label {
    gui::Label::new(
        parent,
        gui::LabelOpts { text, position: gui::dpi(x, y + 3), ..Default::default() },
    )
}

fn output_edit(page: &gui::TabPage, y: i32, height: i32) -> gui::Edit {
    let out = gui::Edit::new(
        page,
        gui::EditOpts {
            position: gui::dpi(10, y),
            width: gui::dpi_x(800),
            height: gui::dpi_y(height),
            control_style: co::ES::MULTILINE | co::ES::READONLY | co::ES::AUTOVSCROLL,
            window_style: co::WS::CHILD | co::WS::VISIBLE | co::WS::TABSTOP | co::WS::VSCROLL,
            ..Default::default()
        },
    );
    out
}

#[derive(Clone)]
struct MainWindow {
    wnd: gui::WindowMain,
    _tab: gui::Tab,
}

impl MainWindow {
    fn create_and_run() -> w::AnyResult<i32> {
        let hist = Rc::new(RefCell::new(History::load()));

        let wnd = gui::WindowMain::new(gui::WindowMainOpts {
            title: "pol-coin-analyzer — 거래내역·자금추적",
            size: gui::dpi(850, 700),
            ..Default::default()
        });

        // 상단 공통: 실행파일 경로 (기본값 = GUI와 같은 디렉터리, 수정 가능)
        let (ledger_exe, tracker_exe);
        {
            let h = hist.borrow();
            label(&wnd, "ledger 실행파일", 10, 10);
            ledger_exe = hist_combo(&wnd, &h, "ledger_exe", &default_exe("pol-coin-ledger"), 110, 10, 255);
            label(&wnd, "tracker 실행파일", 425, 10);
            tracker_exe = hist_combo(&wnd, &h, "tracker_exe", &default_exe("pol-coin-tracker"), 530, 10, 255);
        }
        let ledger_browse = gui::Button::new(
            &wnd,
            gui::ButtonOpts { text: "찾기…", position: gui::dpi(370, 8), width: gui::dpi_x(45), ..Default::default() },
        );
        let tracker_browse = gui::Button::new(
            &wnd,
            gui::ButtonOpts { text: "찾기…", position: gui::dpi(790, 8), width: gui::dpi_x(45), ..Default::default() },
        );
        // 핸들러가 Err를 반환하면 winsafe가 앱을 종료시키므로 오류는 여기서 표시하고 삼킨다
        ledger_browse.on().bn_clicked({
            let (wnd, field) = (wnd.clone(), ledger_exe.clone());
            move || {
                if let Err(e) = browse_exe(&wnd, &field) {
                    let _ = wnd.hwnd().MessageBox(
                        &format!("파일 선택 대화상자 오류: {e}"),
                        "pol-coin-analyzer",
                        co::MB::ICONERROR,
                    );
                }
                Ok(())
            }
        });
        tracker_browse.on().bn_clicked({
            let (wnd, field) = (wnd.clone(), tracker_exe.clone());
            move || {
                if let Err(e) = browse_exe(&wnd, &field) {
                    let _ = wnd.hwnd().MessageBox(
                        &format!("파일 선택 대화상자 오류: {e}"),
                        "pol-coin-analyzer",
                        co::MB::ICONERROR,
                    );
                }
                Ok(())
            }
        });
        // ↓키 드롭다운 부착 — user wm_create는 창당 마지막 1개만 실행되므로 창별로 일괄 등록
        wnd.on().wm_create({
            let (e1, e2) = (ledger_exe.clone(), tracker_exe.clone());
            move |_| {
                attach_down_open(&e1.cb);
                attach_down_open(&e2.cb);
                Ok(0)
            }
        });

        let ledger = LedgerTab::new(&wnd, ledger_exe.clone(), hist.clone());
        let tracker = TrackerTab::new(&wnd, tracker_exe.clone(), hist.clone());
        let tab = gui::Tab::new(
            &wnd,
            gui::TabOpts {
                position: gui::dpi(10, 42),
                size: gui::dpi(830, 648),
                pages: &[
                    ("거래내역 (ledger)", ledger.page.clone()),
                    ("자금추적 (tracker)", tracker.page.clone()),
                ],
                ..Default::default()
            },
        );

        let new_self = Self { wnd, _tab: tab };
        new_self.wnd.run_main(None)
    }
}

/// 거래내역(ledger) 탭
#[derive(Clone)]
struct LedgerTab {
    page: gui::TabPage,
}

impl LedgerTab {
    fn new(parent: &(impl GuiParent + 'static), exe: HistField, hist: Rc<RefCell<History>>) -> Self {
        let page = gui::TabPage::new(parent, gui::TabPageOpts::default());

        let (wallet, chain, api_key, from, to, output, tx);
        {
            let h = hist.borrow();
            label(&page, "지갑주소", 10, 10);
            wallet = hist_combo(&page, &h, "ledger_wallet", "", 110, 10, 600);
            label(&page, "체인", 10, 40);
            chain = hist_combo(&page, &h, "ledger_chain", "", 110, 40, 130);
            label(&page, "(빈칸=주소로 자동 추정)", 250, 40);
            label(&page, "API 키", 430, 40);
            api_key = hist_combo(&page, &h, "ledger_api", "", 490, 40, 220);
            label(&page, "시작일", 10, 70);
            from = hist_combo(&page, &h, "ledger_from", "", 110, 70, 100);
            label(&page, "종료일", 230, 70);
            to = hist_combo(&page, &h, "ledger_to", "", 300, 70, 100);
            label(&page, "출력파일", 430, 70);
            output = hist_combo(&page, &h, "ledger_output", "", 490, 70, 220);
            label(&page, "타겟 tx", 10, 100);
            tx = hist_combo(&page, &h, "ledger_tx", "", 110, 100, 500);
        }
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts { text: "실행", position: gui::dpi(640, 98), width: gui::dpi_x(90), ..Default::default() },
        );
        let out = output_edit(&page, 135, 455);

        // 이 페이지 소속 입력칸 (↓키 부착용) / exe 포함 목록 (히스토리 갱신용)
        let page_fields = vec![
            wallet.clone(), chain.clone(), api_key.clone(), from.clone(),
            to.clone(), output.clone(), tx.clone(),
        ];
        let mut hist_fields = page_fields.clone();
        hist_fields.push(exe.clone());

        page.on().wm_create({
            let fields = page_fields;
            move |_| {
                for f in &fields {
                    attach_down_open(&f.cb);
                }
                Ok(0)
            }
        });

        let new_self = Self { page: page.clone() };
        run_btn.on().bn_clicked({
            let (page, run_btn2, out) = (page.clone(), run_btn.clone(), out.clone());
            move || {
                {
                    let mut h = hist.borrow_mut();
                    for f in &hist_fields {
                        h.push(f.id, &f.text());
                    }
                    h.save();
                }
                {
                    let h = hist.borrow();
                    for f in &hist_fields {
                        f.reload(&h);
                    }
                }
                let mut args = Vec::new();
                push_opt(&mut args, "-w", &wallet.text());
                push_opt(&mut args, "-c", &chain.text());
                push_opt(&mut args, "-k", &api_key.text());
                push_opt(&mut args, "--from", &from.text());
                push_opt(&mut args, "--to", &to.text());
                push_opt(&mut args, "-t", &tx.text());
                push_opt(&mut args, "-o", &output.text());
                spawn_run(&page, &run_btn2, &out, exe.text(), args);
                Ok(())
            }
        });
        new_self
    }
}

/// 자금추적(tracker) 탭
#[derive(Clone)]
struct TrackerTab {
    page: gui::TabPage,
}

impl TrackerTab {
    fn new(parent: &(impl GuiParent + 'static), exe: HistField, hist: Rc<RefCell<History>>) -> Self {
        let page = gui::TabPage::new(parent, gui::TabPageOpts::default());

        let (wallet, asset, chain, api_key, from, to, output, depth, max_children, max_wallets, tx);
        {
            let h = hist.borrow();
            label(&page, "지갑주소", 10, 10);
            wallet = hist_combo(&page, &h, "tracker_wallet", "", 110, 10, 600);
            label(&page, "자산", 10, 40);
            asset = hist_combo(&page, &h, "tracker_asset", "", 110, 40, 90);
            label(&page, "체인", 220, 40);
            chain = hist_combo(&page, &h, "tracker_chain", "", 270, 40, 130);
            label(&page, "API 키", 430, 40);
            api_key = hist_combo(&page, &h, "tracker_api", "", 490, 40, 220);
            label(&page, "시작일", 10, 70);
            from = hist_combo(&page, &h, "tracker_from", "", 110, 70, 100);
            label(&page, "종료일", 230, 70);
            to = hist_combo(&page, &h, "tracker_to", "", 300, 70, 100);
            label(&page, "출력파일", 430, 70);
            output = hist_combo(&page, &h, "tracker_output", "", 490, 70, 220);
            label(&page, "깊이", 10, 100);
            depth = hist_combo(&page, &h, "tracker_depth", "5", 110, 100, 50);
            label(&page, "자식 상한", 180, 100);
            max_children = hist_combo(&page, &h, "tracker_children", "10", 260, 100, 50);
            label(&page, "지갑 상한", 330, 100);
            max_wallets = hist_combo(&page, &h, "tracker_wallets", "100", 410, 100, 60);
            label(&page, "타겟 tx", 10, 130);
            tx = hist_combo(&page, &h, "tracker_tx", "", 110, 130, 500);
        }
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts { text: "실행", position: gui::dpi(640, 128), width: gui::dpi_x(90), ..Default::default() },
        );
        let out = output_edit(&page, 165, 425);

        let page_fields = vec![
            wallet.clone(), asset.clone(), chain.clone(), api_key.clone(), from.clone(),
            to.clone(), output.clone(), depth.clone(), max_children.clone(),
            max_wallets.clone(), tx.clone(),
        ];
        let mut hist_fields = page_fields.clone();
        hist_fields.push(exe.clone());

        page.on().wm_create({
            let fields = page_fields;
            move |_| {
                for f in &fields {
                    attach_down_open(&f.cb);
                }
                Ok(0)
            }
        });

        let new_self = Self { page: page.clone() };
        run_btn.on().bn_clicked({
            let (page, run_btn2, out) = (page.clone(), run_btn.clone(), out.clone());
            move || {
                {
                    let mut h = hist.borrow_mut();
                    for f in &hist_fields {
                        h.push(f.id, &f.text());
                    }
                    h.save();
                }
                {
                    let h = hist.borrow();
                    for f in &hist_fields {
                        f.reload(&h);
                    }
                }
                let mut args = Vec::new();
                push_opt(&mut args, "-w", &wallet.text());
                push_opt(&mut args, "-a", &asset.text());
                push_opt(&mut args, "-c", &chain.text());
                push_opt(&mut args, "-k", &api_key.text());
                push_opt(&mut args, "--from", &from.text());
                push_opt(&mut args, "--to", &to.text());
                push_opt(&mut args, "--depth", &depth.text());
                push_opt(&mut args, "--max-children", &max_children.text());
                push_opt(&mut args, "--max-wallets", &max_wallets.text());
                push_opt(&mut args, "-t", &tx.text());
                push_opt(&mut args, "-o", &output.text());
                spawn_run(&page, &run_btn2, &out, exe.text(), args);
                Ok(())
            }
        });
        new_self
    }
}
