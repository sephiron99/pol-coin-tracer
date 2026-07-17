//! GUI 본체 — ledger/tracker 탭에서 옵션을 입력받아 CLI 인자로 변환해 실행하고,
//! 표준출력+표준에러를 출력 영역(textarea)에 표시한다

use std::process::Command;

use winsafe::{self as w, co, gui, prelude::*};

/// 멀티라인 Edit의 표시 한도 — 초과분은 잘라내고 안내를 붙인다
const OUTPUT_LIMIT: usize = 100_000;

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

/// 파일 선택 대화상자를 띄워 선택한 .exe 경로를 대상 Edit에 넣는다 (취소하면 그대로)
fn browse_exe(wnd: &gui::WindowMain, target: &gui::Edit) -> w::AnyResult<()> {
    let picked = open_file_dialog(
        wnd.hwnd(),
        "실행파일 선택",
        &[("실행파일 (*.exe)", "*.exe"), ("모든 파일 (*.*)", "*.*")],
    )?;
    if let Some(path) = picked {
        target.set_text(&path)?;
    }
    Ok(())
}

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

fn label(page: &gui::TabPage, text: &str, x: i32, y: i32) -> gui::Label {
    gui::Label::new(
        page,
        gui::LabelOpts { text, position: gui::dpi(x, y + 3), ..Default::default() },
    )
}

fn edit(page: &gui::TabPage, text: &str, x: i32, y: i32, width: i32) -> gui::Edit {
    gui::Edit::new(
        page,
        gui::EditOpts {
            text,
            position: gui::dpi(x, y),
            width: gui::dpi_x(width),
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
        let wnd = gui::WindowMain::new(gui::WindowMainOpts {
            title: "pol-coin-analyzer — 거래내역·자금추적",
            size: gui::dpi(850, 700),
            ..Default::default()
        });

        // 상단 공통: 실행파일 경로 (기본값 = GUI와 같은 디렉터리, 수정 가능)
        let _l1 = gui::Label::new(
            &wnd,
            gui::LabelOpts { text: "ledger 실행파일", position: gui::dpi(10, 13), ..Default::default() },
        );
        let ledger_exe = gui::Edit::new(
            &wnd,
            gui::EditOpts {
                text: &default_exe("pol-coin-ledger"),
                position: gui::dpi(110, 10),
                width: gui::dpi_x(255),
                ..Default::default()
            },
        );
        let ledger_browse = gui::Button::new(
            &wnd,
            gui::ButtonOpts { text: "찾기…", position: gui::dpi(370, 8), width: gui::dpi_x(45), ..Default::default() },
        );
        let _l2 = gui::Label::new(
            &wnd,
            gui::LabelOpts { text: "tracker 실행파일", position: gui::dpi(425, 13), ..Default::default() },
        );
        let tracker_exe = gui::Edit::new(
            &wnd,
            gui::EditOpts {
                text: &default_exe("pol-coin-tracker"),
                position: gui::dpi(530, 10),
                width: gui::dpi_x(255),
                ..Default::default()
            },
        );
        let tracker_browse = gui::Button::new(
            &wnd,
            gui::ButtonOpts { text: "찾기…", position: gui::dpi(790, 8), width: gui::dpi_x(45), ..Default::default() },
        );
        // 핸들러가 Err를 반환하면 winsafe가 앱을 종료시키므로 오류는 여기서 표시하고 삼킨다
        ledger_browse.on().bn_clicked({
            let (wnd, edit) = (wnd.clone(), ledger_exe.clone());
            move || {
                if let Err(e) = browse_exe(&wnd, &edit) {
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
            let (wnd, edit) = (wnd.clone(), tracker_exe.clone());
            move || {
                if let Err(e) = browse_exe(&wnd, &edit) {
                    let _ = wnd.hwnd().MessageBox(
                        &format!("파일 선택 대화상자 오류: {e}"),
                        "pol-coin-analyzer",
                        co::MB::ICONERROR,
                    );
                }
                Ok(())
            }
        });

        let ledger = LedgerTab::new(&wnd, ledger_exe.clone());
        let tracker = TrackerTab::new(&wnd, tracker_exe.clone());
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
    fn new(parent: &(impl GuiParent + 'static), exe: gui::Edit) -> Self {
        let page = gui::TabPage::new(parent, gui::TabPageOpts::default());

        label(&page, "지갑주소", 10, 10);
        let wallet = edit(&page, "", 110, 10, 600);
        label(&page, "체인", 10, 40);
        let chain = edit(&page, "", 110, 40, 130);
        label(&page, "(빈칸=주소로 자동 추정)", 250, 40);
        label(&page, "API 키", 430, 40);
        let api_key = edit(&page, "", 490, 40, 220);
        label(&page, "시작일", 10, 70);
        let from = edit(&page, "", 110, 70, 100);
        label(&page, "종료일", 230, 70);
        let to = edit(&page, "", 300, 70, 100);
        label(&page, "출력파일", 430, 70);
        let output = edit(&page, "", 490, 70, 220);
        label(&page, "타겟 tx", 10, 100);
        let tx = edit(&page, "", 110, 100, 500);
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts { text: "실행", position: gui::dpi(640, 98), width: gui::dpi_x(90), ..Default::default() },
        );
        let out = output_edit(&page, 135, 455);

        let new_self = Self { page: page.clone() };
        run_btn.on().bn_clicked({
            let (page, run_btn2, out) = (page.clone(), run_btn.clone(), out.clone());
            move || {
                let mut args = Vec::new();
                push_opt(&mut args, "-w", &wallet.text()?);
                push_opt(&mut args, "-c", &chain.text()?);
                push_opt(&mut args, "-k", &api_key.text()?);
                push_opt(&mut args, "--from", &from.text()?);
                push_opt(&mut args, "--to", &to.text()?);
                push_opt(&mut args, "-t", &tx.text()?);
                push_opt(&mut args, "-o", &output.text()?);
                spawn_run(&page, &run_btn2, &out, exe.text()?, args);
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
    fn new(parent: &(impl GuiParent + 'static), exe: gui::Edit) -> Self {
        let page = gui::TabPage::new(parent, gui::TabPageOpts::default());

        label(&page, "지갑주소", 10, 10);
        let wallet = edit(&page, "", 110, 10, 600);
        label(&page, "자산", 10, 40);
        let asset = edit(&page, "", 110, 40, 90);
        label(&page, "체인", 220, 40);
        let chain = edit(&page, "", 270, 40, 130);
        label(&page, "API 키", 430, 40);
        let api_key = edit(&page, "", 490, 40, 220);
        label(&page, "시작일", 10, 70);
        let from = edit(&page, "", 110, 70, 100);
        label(&page, "종료일", 230, 70);
        let to = edit(&page, "", 300, 70, 100);
        label(&page, "출력파일", 430, 70);
        let output = edit(&page, "", 490, 70, 220);
        label(&page, "깊이", 10, 100);
        let depth = edit(&page, "5", 110, 100, 50);
        label(&page, "자식 상한", 180, 100);
        let max_children = edit(&page, "10", 260, 100, 50);
        label(&page, "지갑 상한", 330, 100);
        let max_wallets = edit(&page, "100", 410, 100, 60);
        label(&page, "타겟 tx", 10, 130);
        let tx = edit(&page, "", 110, 130, 500);
        let run_btn = gui::Button::new(
            &page,
            gui::ButtonOpts { text: "실행", position: gui::dpi(640, 128), width: gui::dpi_x(90), ..Default::default() },
        );
        let out = output_edit(&page, 165, 425);

        let new_self = Self { page: page.clone() };
        run_btn.on().bn_clicked({
            let (page, run_btn2, out) = (page.clone(), run_btn.clone(), out.clone());
            move || {
                let mut args = Vec::new();
                push_opt(&mut args, "-w", &wallet.text()?);
                push_opt(&mut args, "-a", &asset.text()?);
                push_opt(&mut args, "-c", &chain.text()?);
                push_opt(&mut args, "-k", &api_key.text()?);
                push_opt(&mut args, "--from", &from.text()?);
                push_opt(&mut args, "--to", &to.text()?);
                push_opt(&mut args, "--depth", &depth.text()?);
                push_opt(&mut args, "--max-children", &max_children.text()?);
                push_opt(&mut args, "--max-wallets", &max_wallets.text()?);
                push_opt(&mut args, "-t", &tx.text()?);
                push_opt(&mut args, "-o", &output.text()?);
                spawn_run(&page, &run_btn2, &out, exe.text()?, args);
                Ok(())
            }
        });
        new_self
    }
}
