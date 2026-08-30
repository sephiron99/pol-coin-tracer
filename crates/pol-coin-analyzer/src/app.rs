//! GUI 본체 — ledger/tracker 탭에서 입력받은 옵션으로 내장 workflow를 실행하고,
//! 결과를 출력 영역(textarea)에 표시한다.
//! 날짜는 Windows Date and Time Picker, 나머지 입력은 히스토리 콤보박스이며
//! 히스토리는 %APPDATA%\pol-coin-analyzer\history.tsv에 저장 (API 키는 세션 내에서만)

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::rc::Rc;

use chrono::NaiveDate;
use pol_coin_ledger::LedgerOptions;
use pol_coin_tracker::TrackerOptions;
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
    fn GetKeyState(virtual_key: i32) -> i16;
    fn SendMessageW(hwnd: *mut std::ffi::c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn SetWindowSubclass(
        hwnd: *mut std::ffi::c_void,
        pfn: SubclassProc,
        id: usize,
        ref_data: usize,
    ) -> i32;
    fn DefSubclassProc(
        hwnd: *mut std::ffi::c_void,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut std::ffi::c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> isize;
}

const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_GETDLGCODE: u32 = 0x0087;
const VK_ESCAPE: usize = 0x1b;
const VK_DOWN: usize = 0x28;
const DLGC_WANTMESSAGE: isize = 0x0004;
const CB_SHOWDROPDOWN: u32 = 0x014F;
const CB_GETDROPPEDSTATE: u32 = 0x0157;
const DTM_FIRST: u32 = 0x1000;
const DTM_SETSYSTEMTIME: u32 = DTM_FIRST + 2;
const DTM_SETFORMATW: u32 = DTM_FIRST + 50;
const GDT_NONE: usize = 1;

/// Edit의 Esc가 `IsDialogMessage`에서 dialog 취소 명령으로 바뀌지 않게 소비한다.
/// 콤보 내부 Edit이면 목록이 닫혀 있을 때 ↓키로 드롭다운을 여는 기능도 처리한다.
unsafe extern "system" fn edit_key_proc(
    hwnd: *mut std::ffi::c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    combo: usize,
) -> isize {
    // IsDialogMessage가 Esc를 IDCANCEL로 바꾸기 전에 현재 Edit가 직접 처리한다고 알린다.
    // 다른 키에는 이 플래그를 반환하지 않아 Tab 키 포커스 이동 등은 그대로 유지한다.
    if msg == WM_GETDLGCODE && unsafe { GetKeyState(VK_ESCAPE as i32) } < 0 {
        return unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) } | DLGC_WANTMESSAGE;
    }
    if msg == WM_KEYDOWN && wparam == VK_ESCAPE {
        if combo != 0 {
            let combo = combo as *mut std::ffi::c_void;
            if unsafe { SendMessageW(combo, CB_GETDROPPEDSTATE, 0, 0) } != 0 {
                unsafe { SendMessageW(combo, CB_SHOWDROPDOWN, 0, 0) };
            }
        }
        return 0;
    }
    if msg == WM_CHAR && wparam == VK_ESCAPE {
        return 0;
    }
    if msg == WM_KEYDOWN && wparam == VK_DOWN && combo != 0 {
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
        unsafe { SetWindowSubclass(info.hwnd_item, edit_key_proc, 1, combo_ptr as usize) };
    }
}

/// 일반 Edit에도 Esc 취소 방지 서브클래스를 붙인다.
fn attach_escape_guard(edit: &gui::Edit) {
    unsafe { SetWindowSubclass(edit.hwnd().ptr(), edit_key_proc, 1, 0) };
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

// ── 날짜 선택기 ────────────────────────────────────────────────────────────

#[derive(Clone)]
struct DateField {
    picker: gui::DateTimePicker,
}

impl DateField {
    /// 체크가 해제된 DTP는 기존의 빈 날짜와 동일하게 `None`으로 해석한다.
    fn date(&self, field: &str) -> Result<Option<NaiveDate>, String> {
        match self.picker.date() {
            Ok(value) => {
                NaiveDate::from_ymd_opt(value.wYear.into(), value.wMonth.into(), value.wDay.into())
                    .map(Some)
                    .ok_or_else(|| {
                        format!(
                            "{field}에서 올바르지 않은 날짜를 선택했습니다: {:04}-{:02}-{:02}",
                            value.wYear, value.wMonth, value.wDay
                        )
                    })
            }
            Err(error) if error == co::ERROR::INVALID_DATA => Ok(None),
            Err(error) => Err(format!("{field}을(를) 읽을 수 없습니다: {error}")),
        }
    }

    /// 표시 형식을 고정하고 최초 상태를 '날짜 없음'으로 만든다.
    fn initialize(&self) {
        let format: Vec<u16> = "yyyy-MM-dd"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            SendMessageW(
                self.picker.hwnd().ptr(),
                DTM_SETFORMATW,
                0,
                format.as_ptr() as isize,
            );
            SendMessageW(self.picker.hwnd().ptr(), DTM_SETSYSTEMTIME, GDT_NONE, 0);
            // DTP도 IsDialogMessage의 Esc 취소 대상이 되지 않도록 같은 방어를 적용한다.
            SetWindowSubclass(self.picker.hwnd().ptr(), edit_key_proc, 1, 0);
        }
    }
}

/// `DTS_UPDOWN`을 제외해 아래 화살표로 월간 달력이 펼쳐지는 expanded UI를 사용한다.
fn date_picker(parent: &(impl GuiParent + 'static), x: i32, y: i32) -> DateField {
    DateField {
        picker: gui::DateTimePicker::new(
            parent,
            gui::DateTimePickerOpts {
                position: gui::dpi(x, y),
                width: gui::dpi_x(110),
                control_style: co::DTS::SHOWNONE | co::DTS::SHORTDATECENTURYFORMAT,
                ..Default::default()
            },
        ),
    }
}

// ── 실행 ──────────────────────────────────────────────────────────────────

fn optional_string(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn required_string(value: String, field: &str) -> Result<String, String> {
    optional_string(value).ok_or_else(|| format!("{field}을(를) 입력하세요"))
}

fn required_number<T>(value: String, field: &str) -> Result<T, String>
where
    T: std::str::FromStr,
{
    let value = required_string(value, field)?;
    value
        .parse()
        .map_err(|_| format!("{field}에 올바른 숫자를 입력하세요: {value}"))
}

/// 출력 파일 경로의 상위 디렉터리를 Windows 탐색기로 연다.
/// 출력 경로가 비어 있으면 자동 파일명이 저장되는 현재 작업 디렉터리를 사용한다.
fn open_output_directory(output: &str) -> Result<(), String> {
    let current = std::env::current_dir()
        .map_err(|error| format!("현재 작업 디렉터리를 확인할 수 없습니다: {error}"))?;
    let directory = match optional_string(output.to_owned()) {
        Some(output) => {
            let path = PathBuf::from(output);
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            if parent.is_absolute() {
                parent.to_owned()
            } else {
                current.join(parent)
            }
        }
        None => current,
    };
    let directory = directory.canonicalize().map_err(|error| {
        format!(
            "출력 디렉터리 {}을(를) 찾을 수 없습니다: {error}",
            directory.display()
        )
    })?;
    let operation: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let directory_wide: Vec<u16> = directory
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            directory_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        )
    };
    if result <= 32 {
        return Err(format!(
            "Windows 탐색기를 실행할 수 없습니다(ShellExecuteW 코드 {result})"
        ));
    }
    Ok(())
}

fn output_folder_button(page: &gui::TabPage, output: HistField) -> gui::Button {
    let button = gui::Button::new(
        page,
        gui::ButtonOpts {
            text: "폴더 열기",
            position: gui::dpi(720, 68),
            width: gui::dpi_x(90),
            ..Default::default()
        },
    );
    button.on().bn_clicked({
        let page = page.clone();
        move || {
            if let Err(error) = open_output_directory(&output.text()) {
                let _ = page
                    .hwnd()
                    .MessageBox(&error, "출력 폴더 열기 오류", co::MB::ICONERROR);
            }
            Ok(())
        }
    });
    button
}

/// 작업 결과를 Edit 컨트롤용 CRLF 텍스트로 바꾸고 표시 한도를 적용한다.
fn format_output(result: Result<String, String>) -> String {
    let body = match result {
        Ok(message) => message,
        Err(error) => format!("오류: {error}"),
    };
    let mut text = body.replace('\n', "\r\n");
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

/// 내장 workflow를 워커 스레드에서 실행하고 UI 스레드에서 출력 Edit·버튼을 갱신한다.
fn spawn_run<F>(page: &gui::TabPage, btn: &gui::Button, out: &gui::Edit, job: F)
where
    F: FnOnce() -> Result<String, String> + Send + 'static,
{
    let _ = out.set_text("실행 중…");
    btn.hwnd().EnableWindow(false);

    let (page2, btn2, out2) = (page.clone(), btn.clone(), out.clone());
    page.spawn_thread(move || {
        let text = format_output(job());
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
        gui::LabelOpts {
            text,
            position: gui::dpi(x, y + 3),
            ..Default::default()
        },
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

        let ledger = LedgerTab::new(&wnd, hist.clone());
        let tracker = TrackerTab::new(&wnd, hist.clone());
        let tab = gui::Tab::new(
            &wnd,
            gui::TabOpts {
                position: gui::dpi(10, 10),
                size: gui::dpi(830, 680),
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
    fn new(parent: &(impl GuiParent + 'static), hist: Rc<RefCell<History>>) -> Self {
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
            from = date_picker(&page, 110, 70);
            label(&page, "종료일", 230, 70);
            to = date_picker(&page, 300, 70);
            label(&page, "출력파일", 430, 70);
            output = hist_combo(&page, &h, "ledger_output", "", 490, 70, 220);
            label(&page, "타겟 tx", 10, 100);
            tx = hist_combo(&page, &h, "ledger_tx", "", 110, 100, 500);
        }
        let _open_folder_btn = output_folder_button(&page, output.clone());
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts {
                text: "실행",
                position: gui::dpi(640, 98),
                width: gui::dpi_x(90),
                ..Default::default()
            },
        );
        let out = output_edit(&page, 135, 455);

        // 이 페이지 소속 입력칸 (↓키 부착과 히스토리 갱신용)
        let hist_fields = vec![
            wallet.clone(),
            chain.clone(),
            api_key.clone(),
            output.clone(),
            tx.clone(),
        ];

        page.on().wm_create({
            let fields = hist_fields.clone();
            let (from, to) = (from.clone(), to.clone());
            let out = out.clone();
            move |_| {
                for f in &fields {
                    attach_down_open(&f.cb);
                }
                from.initialize();
                to.initialize();
                attach_escape_guard(&out);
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
                let values = (
                    wallet.text(),
                    chain.text(),
                    api_key.text(),
                    output.text(),
                    tx.text(),
                );
                let dates = (from.date("시작일"), to.date("종료일"));
                spawn_run(&page, &run_btn2, &out, move || {
                    let options = LedgerOptions {
                        wallet: required_string(values.0, "지갑주소")?,
                        chain: optional_string(values.1),
                        api_key: optional_string(values.2),
                        from: dates.0?,
                        to: dates.1?,
                        output: optional_string(values.3).map(PathBuf::from),
                        tx: optional_string(values.4),
                    };
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| format!("비동기 런타임 생성 실패: {error}"))?;
                    let report = runtime
                        .block_on(pol_coin_ledger::run(options))
                        .map_err(|error| error.to_string())?;
                    Ok(format!("거래내역 작업 완료\n\n{report}"))
                });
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
    fn new(parent: &(impl GuiParent + 'static), hist: Rc<RefCell<History>>) -> Self {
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
            from = date_picker(&page, 110, 70);
            label(&page, "종료일", 230, 70);
            to = date_picker(&page, 300, 70);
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
        let _open_folder_btn = output_folder_button(&page, output.clone());
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts {
                text: "실행",
                position: gui::dpi(640, 128),
                width: gui::dpi_x(90),
                ..Default::default()
            },
        );
        let out = output_edit(&page, 165, 425);

        let hist_fields = vec![
            wallet.clone(),
            asset.clone(),
            chain.clone(),
            api_key.clone(),
            output.clone(),
            depth.clone(),
            max_children.clone(),
            max_wallets.clone(),
            tx.clone(),
        ];

        page.on().wm_create({
            let fields = hist_fields.clone();
            let (from, to) = (from.clone(), to.clone());
            let out = out.clone();
            move |_| {
                for f in &fields {
                    attach_down_open(&f.cb);
                }
                from.initialize();
                to.initialize();
                attach_escape_guard(&out);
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
                let values = (
                    wallet.text(),
                    asset.text(),
                    chain.text(),
                    api_key.text(),
                    output.text(),
                    depth.text(),
                    max_children.text(),
                    max_wallets.text(),
                    tx.text(),
                );
                let dates = (from.date("시작일"), to.date("종료일"));
                spawn_run(&page, &run_btn2, &out, move || {
                    let options = TrackerOptions {
                        wallet: required_string(values.0, "지갑주소")?,
                        asset: required_string(values.1, "자산")?,
                        chain: optional_string(values.2),
                        api_key: optional_string(values.3),
                        from: dates.0?.ok_or_else(|| "시작일을 선택하세요".to_string())?,
                        to: dates.1?,
                        output: optional_string(values.4).map(PathBuf::from),
                        depth: required_number(values.5, "깊이")?,
                        max_children: required_number(values.6, "자식 상한")?,
                        max_wallets: required_number(values.7, "지갑 상한")?,
                        tx: optional_string(values.8),
                    };
                    let runtime = tokio::runtime::Builder::new_multi_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| format!("비동기 런타임 생성 실패: {error}"))?;
                    let report = runtime
                        .block_on(pol_coin_tracker::run(options))
                        .map_err(|error| error.to_string())?;
                    Ok(format!("자금추적 작업 완료\n\n{report}"))
                });
                Ok(())
            }
        });
        new_self
    }
}
